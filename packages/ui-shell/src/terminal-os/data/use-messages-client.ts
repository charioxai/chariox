// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Data-layer hooks for the built-in Messages window (row 1039): watches the memory-only
// `messages` kernel resource feed (zero polling), loads threads and messages strictly
// in React memory, and keeps zero SMS data in localStorage or sessionStorage.
import { NonSmsKernels, SmsKernels } from "./use-messages-unread.js"
import { useContext, useCallback, useEffect, useMemo, useRef, useState } from "react"
import {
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
import { createKernelMessagesClient } from "@chariox/terminal-domain/messages"
import { reportBackgroundReadError } from "../ui-error.js"
import { useContactsData } from "./use-contacts-client.js"
import { refusedByLock, useReadsAfterUnlock } from "./use-reads-after-unlock.js"

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

/** What a person reads when their own action failed; the lock's "enter your PIN" is no help once the screen is open again. */
const actionError = (error: unknown, whileLocked: string) => refusedByLock(error) ? whileLocked : errorMessage(error)

/** The conversation is gone: its last text was deleted, here or by an agent. */
function threadGone(error: unknown): boolean {
  return (error as { readonly code?: unknown } | null)?.code === "messages_thread_not_found"
}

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
  readonly error: string | null
  readonly selectedThreadId: string | null
  readonly selectThread: (threadId: string | null) => void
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
  const { contacts } = useContactsData(navigator, client?.kernelId ?? initial, kernels, injectedContacts)
  const [status, setStatus] = useState<MessagesStatus | null>(null)
  const [statusLoaded, setStatusLoaded] = useState(false)
  const [threads, setThreads] = useState<readonly SmsThreadSummary[]>([])
  const [threadsLoaded, setThreadsLoaded] = useState(false)
  const [selectedThreadId, setSelectedThreadId] = useState<string | null>(initialThreadId ?? null)
  const [activeThread, setActiveThread] = useState<SmsThreadSummary | null>(null)
  const [messages, setMessages] = useState<readonly SmsMessageRecord[]>([])
  const [loadingThreads, setLoadingThreads] = useState(false)
  const [loadingMessages, setLoadingMessages] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const selectedRef = useRef<string | null>(selectedThreadId)
  selectedRef.current = selectedThreadId
  const startRead = useReadsAfterUnlock(client)

  useEffect(() => {
    if (initialThreadId) setSelectedThreadId(initialThreadId)
  }, [initialThreadId])

  const listRequest = useRef(0)
  const loadThreads = useCallback(async (c: KernelMessagesClient) => {
    const request = ++listRequest.current
    const keptForUnlock = startRead("threads", () => { void loadThreads(c) })
    let loaded = true
    setLoadingThreads(true)
    try {
      const page = await c.listThreads(100)
      if (request !== listRequest.current) return
      setThreads(page.threads)
      setStatus(prev => prev ? { ...prev, unread_count: page.unread_count } : prev)
    } catch (err) {
      if (request !== listRequest.current) return
      loaded = !keptForUnlock(err)
      if (loaded) setError(errorMessage(err))
    } finally {
      if (request === listRequest.current) {
        setLoadingThreads(false)
        if (loaded) setThreadsLoaded(true)
      }
    }
  }, [startRead])

  const detailRequest = useRef(0)
  const loadThread = useCallback(async (c: KernelMessagesClient, threadId: string) => {
    const request = ++detailRequest.current
    const keptForUnlock = startRead("thread", () => { if (selectedRef.current === threadId) void loadThread(c, threadId) })
    setLoadingMessages(true)
    try {
      const detail = await c.getThread(threadId, 200)
      if (request !== detailRequest.current || selectedRef.current !== threadId) return
      setActiveThread(detail.thread)
      setMessages(shown => keepShownWords(shown, detail.messages))
    } catch (err) {
      if (request !== detailRequest.current || keptForUnlock(err)) return
      if (threadGone(err)) setSelectedThreadId(current => current === threadId ? null : current)
      else setError(errorMessage(err))
    } finally {
      if (request === detailRequest.current) setLoadingMessages(false)
    }
  }, [startRead])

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
      void loadThreads(client)
    }).catch(err => reportBackgroundReadError("messages.mark_read", err))
  }, [client, selectedThreadId, readThrough, loadThreads])

  // Initial status load when kernel changes.
  useEffect(() => {
    // The window is keyed by kernel. A transport interruption leaves its
    // last reading in memory until the same machine supplies fresh data.
    if (!client) return
    let cancelled = false
    setError(null)
    const loadStatus = () => {
      const keptForUnlock = startRead("status", loadStatus)
      void client.status().then(next => {
        if (cancelled) return
        setStatus(next)
        setStatusLoaded(true)
        if (next.sms_capable) void loadThreads(client)
        else setThreadsLoaded(true)
      }).catch(err => {
        if (cancelled || keptForUnlock(err)) return
        setStatusLoaded(true)
        setThreadsLoaded(true)
        setError(errorMessage(err))
      })
    }
    loadStatus()
    return () => { cancelled = true }
  }, [client, loadThreads, startRead])

  // Subscribe to the `messages` kernel resource feed (zero polling) so incoming SMS & rule edits push live.
  useEffect(() => {
    if (!navigator?.watchKernelResource || !client) return
    let lastRevision: number | null = null
    return navigator.watchKernelResource(client.kernelId, messagesStatusResource, undefined, {}, next => {
      setStatus(next)
      setStatusLoaded(true)
      if (next.sms_capable && lastRevision !== null && next.threads_revision !== lastRevision) {
        void loadThreads(client)
        const current = selectedRef.current
        if (current) void loadThread(client, current)
      }
      lastRevision = next.threads_revision
    })
  }, [navigator, client, loadThreads, loadThread])

  // Load messages when the selected thread changes.
  useEffect(() => {
    if (!selectedThreadId) {
      setActiveThread(null)
      setMessages([])
      return
    }
    if (client) void loadThread(client, selectedThreadId)
  }, [client, selectedThreadId, loadThread])

  const sendMessage = useCallback(async (to: string, body: string): Promise<SmsThreadSummary | null> => {
    if (!client) return null
    setError(null)
    try {
      const selectedAtSend = selectedRef.current
      const sent = await client.send(to, body)
      if (selectedRef.current !== selectedAtSend) {
        void loadThreads(client)
        return sent.thread
      }
      setSelectedThreadId(sent.thread.thread_id)
      setActiveThread(sent.thread)
      setMessages(prev => {
        if (selectedRef.current !== sent.thread.thread_id) return [sent.message]
        return prev.some(m => m.message_id === sent.message.message_id)
          ? prev.map(m => m.message_id === sent.message.message_id ? sent.message : m)
          : [...prev, sent.message]
      })
      setThreads(prev => [sent.thread, ...prev.filter(t => t.thread_id !== sent.thread.thread_id)])
      return sent.thread
    } catch (err) {
      setError(actionError(err, "The message was not sent because the screen was locked. Send it again."))
      // A failed send is still persisted on the kernel for inline retry: refresh to show it.
      void loadThreads(client)
      if (selectedRef.current) void loadThread(client, selectedRef.current)
      return null
    }
  }, [client, loadThreads, loadThread])

  const deleteMessage = useCallback(async (messageId: string) => {
    if (!client) return
    setError(null)
    try {
      const deleted = await client.deleteMessage(messageId)
      setStatus(prev => prev ? { ...prev, unread_count: deleted.unread_count } : prev)
      setMessages(prev => prev.filter(m => m.message_id !== messageId))
      void loadThreads(client)
      // The last text takes the conversation with it: the machine says so.
      if (selectedRef.current) void loadThread(client, selectedRef.current)
    } catch (err) {
      setError(actionError(err, "The message was not deleted because the screen was locked. Try again."))
    }
  }, [client, loadThreads, loadThread])

  const deleteThread = useCallback(async (threadId: string) => {
    if (!client) return
    setError(null)
    try {
      const deleted = await client.deleteThread(threadId)
      setStatus(prev => prev ? { ...prev, unread_count: deleted.unread_count } : prev)
      setThreads(prev => prev.filter(t => t.thread_id !== threadId))
      if (selectedRef.current === threadId) {
        setSelectedThreadId(null)
        setActiveThread(null)
        setMessages([])
      }
    } catch (err) {
      setError(actionError(err, "The conversation was not deleted because the screen was locked. Try again."))
    }
  }, [client])

  const saveRules = useCallback(async (rules: MessagesRules): Promise<MessagesRules | null> => {
    if (!client) return null
    setError(null)
    try {
      const saved = await client.setRules(rules)
      setStatus(prev => prev ? { ...prev, rules: saved } : prev)
      return saved
    } catch (err) {
      setError(actionError(err, "The rules were not saved because the screen was locked. Save them again."))
      return null
    }
  }, [client])

  const refresh = useCallback(async () => {
    if (!client) return
    const keptForUnlock = startRead("status", () => { void refresh() })
    setError(null)
    try {
      const next = await client.status()
      setStatus(next)
      setStatusLoaded(true)
      if (next.sms_capable) {
        await loadThreads(client)
        if (selectedRef.current) await loadThread(client, selectedRef.current)
      }
    } catch (err) {
      if (!keptForUnlock(err)) setError(errorMessage(err))
    }
  }, [client, loadThreads, loadThread, startRead])

  return {
    client,
    status,
    statusLoaded,
    threads,
    threadsLoaded,
    activeThread: activeThread?.thread_id === selectedThreadId ? activeThread : null,
    messages: activeThread?.thread_id === selectedThreadId ? messages : [],
    contacts,
    loadingThreads,
    loadingMessages,
    error,
    selectedThreadId,
    selectThread: setSelectedThreadId,
    sendMessage,
    deleteMessage,
    deleteThread,
    saveRules,
    refresh,
    clearError: () => setError(null),
  }
}
