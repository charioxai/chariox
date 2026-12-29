// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Data-layer hooks for the built-in Messages window (row 1039): watches the memory-only
// `messages` kernel resource feed (zero polling), loads threads and messages strictly
// in React memory, and keeps zero SMS data in localStorage or sessionStorage.
import { NonSmsKernels, SmsKernels } from "./use-messages-unread.js"
import { useContext, useCallback, useEffect, useMemo, useRef, useState } from "react"
import {
  deviceLockResource,
  isKernelAwayMessage,
  kernelSupportsMessages,
  messagesStatusResource,
  type KernelContactsClient,
  type KernelId,
  type KernelMessagesClient,
  type MessagesRules,
  type MessagesStatus,
  type Navigator,
  type OutlineKernel,
  type PhoneContact,
  type SmsMessageRecord,
  type SmsThreadSummary,
} from "@chariox/terminal-domain"
import { createKernelMessagesClient, messagesThreadDetailResource, messagesThreadsResource } from "@chariox/terminal-domain/messages"
import { reportBackgroundReadError } from "../ui-error.js"
import { useOptionalDataStore } from "./data-context.js"
import { watchWindowPointerRelease } from "./pointer-reorder-hold.js"
import { useContactsData } from "./use-contacts-client.js"
import { refusedByLock, useReadsAfterUnlock } from "./use-reads-after-unlock.js"
import { useOptionalResource } from "./use-resource.js"

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

/** What a person reads when their own action failed; the lock's "enter your PIN" is no help once the screen is open again. */
const actionError = (error: unknown, whileLocked: string) => refusedByLock(error) ? whileLocked : errorMessage(error)

/** The conversation or text is already gone: deleted here, on another device, or by an agent. */
function threadGone(error: unknown): boolean {
  const code = (error as { readonly code?: unknown } | null)?.code
  if (code === "messages_thread_not_found" || code === "messages_message_not_found") return true
  return /\b(not found|already deleted|does not exist|no such (thread|conversation|message))\b/i.test(errorMessage(error))
}

function isOfflineReadError(error: unknown): boolean {
  const msg = errorMessage(error)
  return isKernelAwayMessage(msg) || /\b(offline|disconnected|unreachable|not connected|connection (closed|lost|reset))\b/i.test(msg)
}

function sameThreads(a: readonly SmsThreadSummary[], b: readonly SmsThreadSummary[]): boolean {
  if (a === b) return true
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    const x = a[i]!, y = b[i]!
    if (
      x.thread_id !== y.thread_id ||
      x.peer !== y.peer ||
      x.contact_name !== y.contact_name ||
      x.can_reply !== y.can_reply ||
      x.last_message_preview !== y.last_message_preview ||
      x.last_message_at_ms !== y.last_message_at_ms ||
      x.unread_count !== y.unread_count ||
      x.last_message_direction !== y.last_message_direction ||
      Boolean(x.text_locked) !== Boolean(y.text_locked)
    ) return false
  }
  return true
}

function sameMessages(a: readonly SmsMessageRecord[], b: readonly SmsMessageRecord[]): boolean {
  if (a === b) return true
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    const x = a[i]!, y = b[i]!
    if (
      x.message_id !== y.message_id ||
      x.seq !== y.seq ||
      x.state !== y.state ||
      x.body !== y.body ||
      x.timestamp_ms !== y.timestamp_ms ||
      x.read_at_ms !== y.read_at_ms ||
      Boolean(x.text_locked) !== Boolean(y.text_locked)
    ) return false
  }
  return true
}

type ScopedValue<T> = { readonly scope: string; readonly value: T }

/** Reading a text locks it on the machine. What this conversation already shows stays until the person leaves it. */
function keepShownWords(shown: readonly SmsMessageRecord[], next: readonly SmsMessageRecord[]): readonly SmsMessageRecord[] {
  if (!next.some(message => message.text_locked)) return next
  const words = new Map(shown.filter(message => !message.text_locked).map(message => [message.message_id, message.body]))
  return next.map(message => {
    const body = message.text_locked && words.get(message.message_id)
    if (body === undefined) return message
    const { text_locked: _locked, ...readable } = message
    return { ...readable, body }
  })
}

export function useMessagesClient(
  navigator: Pick<Navigator, "openViewLink"> | undefined,
  initial: KernelId | null,
  kernels: readonly OutlineKernel[],
  injected?: KernelMessagesClient,
): KernelMessagesClient | null {
  const capable = useContext(SmsKernels)
  const nonSms = useContext(NonSmsKernels)
  const target = useMemo(() => {
    const eligible = kernels.filter(k => kernelSupportsMessages(k) && capable.has(k.id))
    if (!initial) return eligible[0] ?? null
    const matched = eligible.find(k => k.id === initial)
    if (matched) return matched
    const initialKernel = kernels.find(k => k.id === initial)
    if (!initialKernel || nonSms.has(initial) || (initialKernel.connectivity.state === "connected" && !kernelSupportsMessages(initialKernel))) {
      return eligible[0] ?? null
    }
    return null
  }, [initial, kernels, capable, nonSms])

  const connectedId = target && target.connectivity.state === "connected" ? target.id : null
  const [managed, setManaged] = useState<KernelMessagesClient | null>(null)

  useEffect(() => {
    if (injected || !navigator?.openViewLink || !connectedId) {
      setManaged(null)
      return
    }
    const link = navigator.openViewLink(connectedId)
    setManaged(createKernelMessagesClient(connectedId, link))
    return () => {
      void link.close()
    }
  }, [injected, navigator, connectedId])

  return injected ?? (managed?.kernelId === connectedId ? managed : null)
}

export interface MessagesDataState {
  readonly client: KernelMessagesClient | null
  readonly status: MessagesStatus | null
  readonly statusLoaded: boolean
  readonly threads: readonly SmsThreadSummary[]
  readonly threadsLoaded: boolean
  readonly activeThread: SmsThreadSummary | null
  readonly messages: readonly SmsMessageRecord[]
  readonly contacts: readonly PhoneContact[]
  readonly loadingThreads: boolean
  readonly loadingMessages: boolean
  readonly stale: boolean
  readonly error: string | null
  readonly selectedThreadId: string | null
  readonly selectThread: (threadId: string | null) => void
  readonly holdReorder: (holding: boolean) => void
  readonly sendMessage: (to: string, body: string) => Promise<SmsThreadSummary | null>
  readonly deleteMessage: (messageId: string) => Promise<void>
  readonly deleteThread: (threadId: string) => Promise<void>
  readonly saveRules: (rules: MessagesRules) => Promise<MessagesRules | null>
  readonly refresh: () => Promise<void>
  readonly clearError: () => void
}

export function useMessagesData(
  navigator: Pick<Navigator, "openViewLink" | "watchKernelResource"> | undefined,
  initial: KernelId | null,
  kernels: readonly OutlineKernel[],
  showingThread: boolean,
  injected?: KernelMessagesClient,
  initialThreadId?: string | null,
  injectedContacts?: KernelContactsClient,
): MessagesDataState {
  const client = useMessagesClient(navigator, initial, kernels, injected)
  const store = useOptionalDataStore()
  const [retireEpoch, setRetireEpoch] = useState(0)
  const [retired, setRetired] = useState(false)
  useEffect(() => {
    setRetired(false)
    if (!store) return
    const stopRetired = store.onRetired(() => {
      setRetired(true)
      setRetireEpoch(n => n + 1)
    })
    const stopSettled = store.onSettledAfterRetirement(() => {
      setRetired(false)
    })
    return () => { stopRetired(); stopSettled() }
  }, [store])

  const kernelId = client?.kernelId ?? initial ?? null
  const scopeKey = `${retireEpoch}\u001f${kernelId ?? ""}`
  const { contacts } = useContactsData(navigator, kernelId, kernels, injectedContacts)
  const lockView = useOptionalResource(deviceLockResource, kernelId, undefined)
  const deviceLocked = lockView.state === "data" && lockView.data.enforced_for_client && (lockView.data.locked || lockView.data.chariox_locked)
  const hideData = retired || deviceLocked

  const [selectedScoped, setSelectedScoped] = useState<ScopedValue<string | null>>(() => ({ scope: scopeKey, value: initialThreadId ?? null }))
  const selectedThreadId = !retired && selectedScoped.scope === scopeKey ? selectedScoped.value : null
  const setSelectedThreadId = useCallback((next: string | null | ((current: string | null) => string | null)) => {
    setSelectedScoped(prev => {
      const current = prev.scope === scopeKey ? prev.value : null
      const resolved = typeof next === "function" ? next(current) : next
      if (prev.scope === scopeKey && prev.value === resolved) return prev
      return { scope: scopeKey, value: resolved }
    })
  }, [scopeKey])

  const rememberedStatus = useOptionalResource(messagesStatusResource, hideData ? null : kernelId, undefined)
  const rememberedThreads = useOptionalResource(messagesThreadsResource, hideData ? null : kernelId, undefined)
  const detailParams = useMemo(() => ({ threadId: selectedThreadId ?? "" }), [selectedThreadId])
  const rememberedDetail = useOptionalResource(
    messagesThreadDetailResource,
    !hideData && kernelId && selectedThreadId ? kernelId : null,
    detailParams,
  )

  const [localStatus, setLocalStatus] = useState<ScopedValue<MessagesStatus | null>>({ scope: scopeKey, value: null })
  const [localStatusLoaded, setLocalStatusLoaded] = useState<ScopedValue<boolean>>({ scope: scopeKey, value: false })
  const [localThreads, setLocalThreads] = useState<ScopedValue<readonly SmsThreadSummary[]>>({ scope: scopeKey, value: [] })
  const [localThreadsLoaded, setLocalThreadsLoaded] = useState<ScopedValue<boolean>>({ scope: scopeKey, value: false })
  const [localDetail, setLocalDetail] = useState<ScopedValue<{ readonly thread: SmsThreadSummary; readonly messages: readonly SmsMessageRecord[] } | null>>({ scope: scopeKey, value: null })
  const [localOffline, setLocalOffline] = useState<ScopedValue<boolean>>({ scope: scopeKey, value: false })
  const [loadingThreads, setLoadingThreads] = useState(false)
  const [loadingMessages, setLoadingMessages] = useState(false)
  const [errorScoped, setErrorScoped] = useState<ScopedValue<string | null>>({ scope: scopeKey, value: null })

  const setError = useCallback((next: string | null) => {
    setErrorScoped({ scope: scopeKey, value: next })
  }, [scopeKey])
  const error = errorScoped.scope === scopeKey ? errorScoped.value : null

  const scopedLocalStatus = !hideData && localStatus.scope === scopeKey ? localStatus.value : null
  const scopedLocalThreads = !hideData && localThreads.scope === scopeKey ? localThreads.value : []
  const scopedLocalDetail = !hideData && localDetail.scope === scopeKey ? localDetail.value : null
  const status = hideData ? null : (rememberedStatus.state === "data" ? rememberedStatus.data : scopedLocalStatus)
  const threads = hideData ? [] : (rememberedThreads.state === "data" ? rememberedThreads.data : scopedLocalThreads)
  const cachedDetail = !hideData && rememberedDetail.state === "data" && rememberedDetail.data.thread.thread_id === selectedThreadId
    ? rememberedDetail.data
    : null
  const activeThread = hideData ? null : (cachedDetail?.thread
    ?? (scopedLocalDetail && scopedLocalDetail.thread.thread_id === selectedThreadId ? scopedLocalDetail.thread : null))
  const messages = hideData ? [] : (cachedDetail?.messages
    ?? (scopedLocalDetail && scopedLocalDetail.thread.thread_id === selectedThreadId ? scopedLocalDetail.messages : []))

  const selectedRef = useRef<string | null>(selectedThreadId)
  selectedRef.current = selectedThreadId
  const statusRef = useRef<MessagesStatus | null>(status)
  statusRef.current = status
  const threadsRef = useRef<readonly SmsThreadSummary[]>(threads)
  threadsRef.current = threads
  const messagesRef = useRef<{ readonly threadId: string | null; readonly messages: readonly SmsMessageRecord[] }>({
    threadId: activeThread?.thread_id ?? null,
    messages,
  })
  messagesRef.current = { threadId: activeThread?.thread_id ?? null, messages }

  const pointerHoldingRef = useRef(false)
  const pendingThreadsRef = useRef<{ readonly scope: string; readonly list: readonly SmsThreadSummary[] } | null>(null)
  const startRead = useReadsAfterUnlock(client)

  const publishStatus = useCallback((next: MessagesStatus) => {
    if (store && kernelId) store.put(messagesStatusResource, kernelId, undefined, next)
    setLocalStatus({ scope: scopeKey, value: next })
  }, [store, kernelId, scopeKey])

  const updateStatus = useCallback((updater: (prev: MessagesStatus) => MessagesStatus) => {
    const prev = (store && kernelId ? (() => {
      const view = store.view(messagesStatusResource, kernelId, undefined)
      return view.state === "data" ? view.data : statusRef.current
    })() : statusRef.current)
    if (!prev) return
    publishStatus(updater(prev))
  }, [store, kernelId, publishStatus])

  const commitThreads = useCallback((next: readonly SmsThreadSummary[]) => {
    const prev = threadsRef.current
    if (store && kernelId) {
      const nextIds = new Set(next.map(t => t.thread_id))
      for (const old of prev) {
        if (!nextIds.has(old.thread_id)) {
          store.forget(messagesThreadDetailResource, kernelId, { threadId: old.thread_id })
        }
      }
      if (!sameThreads(prev, next) || store.view(messagesThreadsResource, kernelId, undefined).state !== "data") {
        store.put(messagesThreadsResource, kernelId, undefined, next)
      }
    }
    setLocalThreads(current => {
      if (current.scope === scopeKey && sameThreads(current.value, next)) return current
      return { scope: scopeKey, value: next }
    })
    if (selectedRef.current && !next.some(t => t.thread_id === selectedRef.current)) {
      setSelectedThreadId(null)
    }
  }, [store, kernelId, scopeKey, setSelectedThreadId])

  const publishThreads = useCallback((next: readonly SmsThreadSummary[], quiet = false) => {
    if (quiet && pointerHoldingRef.current) {
      const prev = threadsRef.current
      const orderChanged = prev.length !== next.length || prev.some((t, i) => t.thread_id !== next[i]?.thread_id)
      if (orderChanged) {
        pendingThreadsRef.current = { scope: scopeKey, list: next }
        return
      }
    }
    pendingThreadsRef.current = null
    commitThreads(next)
  }, [commitThreads, scopeKey])

  const stopPointerHoldRef = useRef<(() => void) | null>(null)
  useEffect(() => () => { stopPointerHoldRef.current?.(); stopPointerHoldRef.current = null }, [])

  const holdReorder = useCallback((holding: boolean) => {
    stopPointerHoldRef.current?.()
    stopPointerHoldRef.current = null
    pointerHoldingRef.current = holding
    if (holding) {
      stopPointerHoldRef.current = watchWindowPointerRelease(() => {
        stopPointerHoldRef.current = null
        pointerHoldingRef.current = false
        if (pendingThreadsRef.current) {
          const pending = pendingThreadsRef.current
          pendingThreadsRef.current = null
          if (pending.scope === scopeKey) commitThreads(pending.list)
        }
      })
    } else if (pendingThreadsRef.current) {
      const pending = pendingThreadsRef.current
      pendingThreadsRef.current = null
      if (pending.scope === scopeKey) commitThreads(pending.list)
    }
  }, [commitThreads, scopeKey])

  const publishThreadDetail = useCallback((thread: SmsThreadSummary, nextMessages: readonly SmsMessageRecord[]) => {
    const prevShown = messagesRef.current.threadId === thread.thread_id ? messagesRef.current.messages : []
    const kept = keepShownWords(prevShown, nextMessages)
    if (store && kernelId) {
      const existing = store.view(messagesThreadDetailResource, kernelId, { threadId: thread.thread_id })
      const unchanged = existing.state === "data" && sameThreads([existing.data.thread], [thread]) && sameMessages(existing.data.messages, kept)
      if (!unchanged) {
        store.put(messagesThreadDetailResource, kernelId, { threadId: thread.thread_id }, { thread, messages: kept })
      }
    }
    setLocalDetail(current => {
      if (current.scope === scopeKey && current.value && sameThreads([current.value.thread], [thread]) && sameMessages(current.value.messages, kept)) {
        return current
      }
      return { scope: scopeKey, value: { thread, messages: kept } }
    })
  }, [store, kernelId, scopeKey])

  const evictGoneThread = useCallback((threadId: string) => {
    if (store && kernelId) store.forget(messagesThreadDetailResource, kernelId, { threadId })
    commitThreads(threadsRef.current.filter(t => t.thread_id !== threadId))
    if (selectedRef.current === threadId) {
      setSelectedThreadId(null)
      setLocalDetail({ scope: scopeKey, value: null })
    }
  }, [store, kernelId, scopeKey, commitThreads, setSelectedThreadId])

  useEffect(() => {
    if (initialThreadId) setSelectedThreadId(initialThreadId)
  }, [initialThreadId, setSelectedThreadId])

  const listRequest = useRef(0)
  const loadThreads = useCallback(async (c: KernelMessagesClient, quiet = false) => {
    const request = ++listRequest.current
    const keptForUnlock = startRead("threads", () => { void loadThreads(c, true) })
    let loaded = true
    setLoadingThreads(true)
    try {
      const page = await c.listThreads(100)
      if (request !== listRequest.current) return
      setLocalOffline({ scope: scopeKey, value: false })
      publishThreads(page.threads, quiet)
      updateStatus(prev => ({ ...prev, unread_count: page.unread_count }))
    } catch (err) {
      if (request !== listRequest.current) return
      loaded = !keptForUnlock(err)
      if (loaded) {
        if (isOfflineReadError(err) && (threadsRef.current.length > 0 || statusRef.current !== null)) {
          setLocalOffline({ scope: scopeKey, value: true })
        } else {
          setError(errorMessage(err))
        }
      }
    } finally {
      if (request === listRequest.current) {
        setLoadingThreads(false)
        if (loaded) setLocalThreadsLoaded({ scope: scopeKey, value: true })
      }
    }
  }, [startRead, scopeKey, publishThreads, updateStatus, setError])

  const detailRequest = useRef(0)
  const loadThread = useCallback(async (c: KernelMessagesClient, threadId: string) => {
    const request = ++detailRequest.current
    const keptForUnlock = startRead("thread", () => { if (selectedRef.current === threadId) void loadThread(c, threadId) })
    setLoadingMessages(true)
    try {
      const detail = await c.getThread(threadId, 200)
      if (request !== detailRequest.current || selectedRef.current !== threadId) return
      setLocalOffline({ scope: scopeKey, value: false })
      publishThreadDetail(detail.thread, detail.messages)
    } catch (err) {
      if (request !== detailRequest.current || keptForUnlock(err)) return
      if (threadGone(err)) {
        evictGoneThread(threadId)
      } else if (isOfflineReadError(err) && (messagesRef.current.threadId === threadId || threadsRef.current.length > 0)) {
        setLocalOffline({ scope: scopeKey, value: true })
      } else {
        setError(errorMessage(err))
      }
    } finally {
      if (request === detailRequest.current) setLoadingMessages(false)
    }
  }, [startRead, scopeKey, publishThreadDetail, evictGoneThread, setError])

  // A newer text may arrive between rendering this page and the kernel receiving
  // its receipt. Never send an unbounded receipt, even for an empty page.
  const readThrough = showingThread && status?.sms_capable && activeThread &&
    activeThread.thread_id === selectedThreadId && activeThread.unread_count > 0
    ? messages.at(-1)?.seq
    : undefined
  useEffect(() => {
    if (!client || !selectedThreadId || readThrough === undefined) return
    void client.markRead(selectedThreadId, readThrough).then(() => {
      // The receipt reports a global count, not the unread count of this thread.
      void loadThreads(client, true)
    }).catch(err => reportBackgroundReadError("messages.mark_read", err))
  }, [client, selectedThreadId, readThrough, loadThreads])

  // Initial status load when kernel changes.
  useEffect(() => {
    // The window is keyed by kernel. A transport interruption leaves its
    // last reading in memory until the same machine supplies fresh data.
    if (!client || retired) return
    let cancelled = false
    setError(null)
    const loadStatus = () => {
      const keptForUnlock = startRead("status", loadStatus)
      void client.status().then(next => {
        if (cancelled) return
        setLocalOffline({ scope: scopeKey, value: false })
        publishStatus(next)
        setLocalStatusLoaded({ scope: scopeKey, value: true })
        if (next.sms_capable) void loadThreads(client, true)
        else setLocalThreadsLoaded({ scope: scopeKey, value: true })
      }).catch(err => {
        if (cancelled || keptForUnlock(err)) return
        setLocalStatusLoaded({ scope: scopeKey, value: true })
        setLocalThreadsLoaded({ scope: scopeKey, value: true })
        if (isOfflineReadError(err) && (threadsRef.current.length > 0 || statusRef.current !== null)) {
          setLocalOffline({ scope: scopeKey, value: true })
        } else {
          setError(errorMessage(err))
        }
      })
    }
    loadStatus()
    return () => { cancelled = true }
  }, [client, retired, scopeKey, loadThreads, startRead, publishStatus, setError])

  // Subscribe to the `messages` kernel resource feed (zero polling) so incoming SMS & rule edits push live.
  useEffect(() => {
    if (!navigator?.watchKernelResource || !client || retired) return
    let lastRevision: number | null = null
    return navigator.watchKernelResource(client.kernelId, messagesStatusResource, undefined, {}, next => {
      publishStatus(next)
      setLocalStatusLoaded({ scope: scopeKey, value: true })
      if (next.sms_capable && lastRevision !== null && next.threads_revision !== lastRevision) {
        void loadThreads(client, true)
        const current = selectedRef.current
        if (current) void loadThread(client, current)
      }
      lastRevision = next.threads_revision
    })
  }, [navigator, client, retired, scopeKey, loadThreads, loadThread, publishStatus])

  // Load messages when the selected thread changes.
  useEffect(() => {
    if (!selectedThreadId) {
      setLocalDetail({ scope: scopeKey, value: null })
      return
    }
    if (client && !retired) void loadThread(client, selectedThreadId)
  }, [client, retired, selectedThreadId, scopeKey, loadThread])

  const sendMessage = useCallback(async (to: string, body: string): Promise<SmsThreadSummary | null> => {
    if (!client) return null
    setError(null)
    try {
      const selectedAtSend = selectedRef.current
      const sent = await client.send(to, body)
      if (selectedRef.current !== selectedAtSend) {
        void loadThreads(client, true)
        return sent.thread
      }
      setSelectedThreadId(sent.thread.thread_id)
      const prevMessages = messagesRef.current.threadId === sent.thread.thread_id ? messagesRef.current.messages : []
      const nextMessages = prevMessages.some(m => m.message_id === sent.message.message_id)
        ? prevMessages.map(m => m.message_id === sent.message.message_id ? sent.message : m)
        : [...prevMessages, sent.message]
      publishThreadDetail(sent.thread, nextMessages)
      publishThreads([sent.thread, ...threadsRef.current.filter(t => t.thread_id !== sent.thread.thread_id)])
      return sent.thread
    } catch (err) {
      setError(actionError(err, "The message was not sent because the screen was locked. Send it again."))
      // A failed send is still persisted on the kernel for inline retry: refresh to show it.
      void loadThreads(client, true)
      if (selectedRef.current) void loadThread(client, selectedRef.current)
      return null
    }
  }, [client, loadThreads, loadThread, setSelectedThreadId, publishThreadDetail, publishThreads, setError])

  const deleteMessage = useCallback(async (messageId: string) => {
    if (!client) return
    setError(null)
    try {
      const deleted = await client.deleteMessage(messageId)
      updateStatus(prev => ({ ...prev, unread_count: deleted.unread_count }))
      const currentId = selectedRef.current
      if (currentId) {
        const previousView = store && kernelId ? store.view(messagesThreadDetailResource, kernelId, { threadId: currentId }) : null
        const prevThread = previousView?.state === "data" ? previousView.data.thread : activeThread
        const prevMessages = previousView?.state === "data" ? previousView.data.messages : messages
        if (prevThread) publishThreadDetail(prevThread, prevMessages.filter(m => m.message_id !== messageId))
      }
      void loadThreads(client, true)
      // The last text takes the conversation with it: the machine says so.
      if (selectedRef.current) void loadThread(client, selectedRef.current)
    } catch (err) {
      if (threadGone(err)) {
        const currentId = selectedRef.current
        if (currentId && activeThread) {
          const remaining = messages.filter(m => m.message_id !== messageId)
          if (remaining.length === 0) evictGoneThread(currentId)
          else publishThreadDetail(activeThread, remaining)
        }
        void loadThreads(client, true)
        return
      }
      setError(actionError(err, "The message was not deleted because the screen was locked. Try again."))
    }
  }, [client, store, kernelId, activeThread, messages, loadThreads, loadThread, updateStatus, publishThreadDetail, evictGoneThread, setError])

  const deleteThread = useCallback(async (threadId: string) => {
    if (!client) return
    setError(null)
    try {
      const deleted = await client.deleteThread(threadId)
      updateStatus(prev => ({ ...prev, unread_count: deleted.unread_count }))
      evictGoneThread(threadId)
    } catch (err) {
      if (threadGone(err)) {
        evictGoneThread(threadId)
        void loadThreads(client, true)
        return
      }
      setError(actionError(err, "The conversation was not deleted because the screen was locked. Try again."))
    }
  }, [client, updateStatus, evictGoneThread, loadThreads, setError])

  const saveRules = useCallback(async (rules: MessagesRules): Promise<MessagesRules | null> => {
    if (!client) return null
    setError(null)
    try {
      const saved = await client.setRules(rules)
      updateStatus(prev => ({ ...prev, rules: saved }))
      return saved
    } catch (err) {
      setError(actionError(err, "The rules were not saved because the screen was locked. Save them again."))
      return null
    }
  }, [client, updateStatus, setError])

  const refresh = useCallback(async () => {
    if (!client || deviceLocked) return
    const keptForUnlock = startRead("status", () => { void refresh() })
    setError(null)
    try {
      const next = await client.status()
      setLocalOffline({ scope: scopeKey, value: false })
      publishStatus(next)
      setLocalStatusLoaded({ scope: scopeKey, value: true })
      if (next.sms_capable) {
        await loadThreads(client, true)
        if (selectedRef.current) await loadThread(client, selectedRef.current)
      }
    } catch (err) {
      if (!keptForUnlock(err)) {
        if (isOfflineReadError(err) && (threadsRef.current.length > 0 || statusRef.current !== null)) {
          setLocalOffline({ scope: scopeKey, value: true })
        } else {
          setError(errorMessage(err))
        }
      }
    }
  }, [client, deviceLocked, scopeKey, loadThreads, loadThread, startRead, publishStatus, setError])

  const statusLoaded = !hideData && ((localStatusLoaded.scope === scopeKey && localStatusLoaded.value) || rememberedStatus.state === "data")
  const threadsLoaded = !hideData && ((localThreadsLoaded.scope === scopeKey && localThreadsLoaded.value) || rememberedThreads.state === "data")
  const kernelDisconnected = kernelId !== null && kernels.some(k => k.id === kernelId && k.connectivity.state !== "connected")
  const stale = !hideData && (threads.length > 0 || status !== null) && (!client || kernelDisconnected || (localOffline.scope === scopeKey && localOffline.value))

  return {
    client,
    status,
    statusLoaded,
    threads,
    threadsLoaded,
    activeThread,
    messages,
    contacts,
    loadingThreads,
    loadingMessages,
    stale,
    error,
    selectedThreadId,
    selectThread: setSelectedThreadId,
    holdReorder,
    sendMessage,
    deleteMessage,
    deleteThread,
    saveRules,
    refresh,
    clearError: () => setError(null),
  }
}
