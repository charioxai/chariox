// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Built-in Messages App window (row 1039): cellular SMS threads per contact/number,
// picker of the person's contacts, unread badges, inline "Sent by <Agent>"
// attribution, failed-send inline retry, and incoming-SMS rules.
import { OpenArea } from "../../../design-system/OpenArea.js"
import { ToolbarButton } from "../../../design-system/ToolbarButton.js"
import { Fragment, memo, useEffect, useMemo, useRef, useState } from "react"
import {
  clockTime,
  dictationSetupKey,
  insertDictatedWords,
  type ClientStorage,
  type DictationRecorder,
  type KernelContactsClient,
  type KernelId,
  type KernelMessagesClient,
  type MessagesRules,
  type Navigator,
  type OutlineKernel,
  type SmsThreadSummary,
} from "@chariox/terminal-domain"
import { digitsOnly, formatDialNumber } from "@chariox/terminal-domain/phone"
import { isSmsCapableKernel } from "@chariox/terminal-domain/messages"
import { useMessagesData } from "../../data/use-messages-client.js"
import { Icon } from "../../icon.js"
import { DictationModelMenu } from "../../lazy-surfaces.js"
import { reportUiError } from "../../ui-error.js"
import { useCompact } from "../../use-compact.js"
import { useFastTouchTap } from "../../use-fast-touch-tap.js"
import { isDictationLive, useDictation, useDictationKernel } from "../../use-dictation.js"
import { PlaceholderView } from "../program-window.js"
import { MessagesRulesPanel, type AgentChoice } from "./messages-rules-panel.js"
import { MessageBubble } from "./message-bubble.js"
import { ThreadActions } from "./thread-actions.js"
import { DictationBanner } from "../../dictation-banner.js"
import { DictationInlineControls } from "../../dictation-waveform.js"
import { useHeadStyle, warmHeadStyle } from "../../head-style.js"
import { messagesProgramStyles } from "./messages-styles.js"

warmHeadStyle("messages-program", messagesProgramStyles)

export interface MessagesWindowProps {
  readonly navigator?: Pick<Navigator, "openViewLink" | "watchKernelResource"> & Partial<Pick<Navigator, "dictation">>
  readonly client?: KernelMessagesClient
  readonly contactsClient?: KernelContactsClient | undefined
  readonly initial: KernelId | null
  readonly initialThreadId?: string | null
  readonly initialPeer?: string | null
  readonly kernels: readonly OutlineKernel[]
  readonly now?: () => number
  readonly dictationRecorder?: DictationRecorder | undefined
  readonly storage?: ClientStorage | undefined
  readonly principal?: string | null | undefined
  readonly openDictationSettings?: ((kernelId: KernelId | null) => void) | undefined
  readonly notify?: ((message: string) => void) | undefined
  readonly onOpenVault?: ((kernelId: KernelId) => void) | undefined
}

type ViewMode = "threads" | "compose" | "rules"

let messageDateFormat: Intl.DateTimeFormat | null = null

function formatShortTime(timestampMs: number, nowMs: number): string {
  // The modem did not say when the text came.
  if (timestampMs === 0) return "Time not known"
  const diffDays = Math.floor((nowMs - timestampMs) / 86_400_000)
  if (diffDays <= 0) {
    return clockTime(timestampMs)
  }
  return (messageDateFormat ??= new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" })).format(timestampMs)
}

function startsCluster(previous: number | undefined, current: number): boolean {
  return previous === undefined || Math.abs(current - previous) >= 5 * 60_000 ||
    new Date(previous).toDateString() !== new Date(current).toDateString()
}

function formatPeer(peer: string): string {
  return peer.startsWith("+") || /^\d/.test(peer) ? formatDialNumber(peer) : peer
}

function threadLabel(thread: SmsThreadSummary): string {
  return thread.contact_name || formatPeer(thread.peer)
}

export const MessagesWindow = memo(function MessagesWindow(props: MessagesWindowProps) {
  useHeadStyle("messages-program", messagesProgramStyles)
  return <KernelMessagesWindow key={props.client?.kernelId ?? props.initial} {...props} />
})

const KernelMessagesWindow = memo(function KernelMessagesWindow({
  navigator,
  client: injectedClient,
  contactsClient: injectedContactsClient,
  initial,
  initialThreadId,
  initialPeer,
  kernels,
  now = Date.now,
  dictationRecorder,
  storage,
  principal,
  openDictationSettings,
  notify,
  onOpenVault,
}: MessagesWindowProps) {
  const compact = useCompact()
  const windowRef = useRef<HTMLDivElement>(null)
  const [viewMode, setViewMode] = useState<ViewMode>("threads")
  const {
    client,
    status,
    statusLoaded,
    threads,
    threadsLoaded,
    activeThread,
    messages,
    contacts,
    loadingMessages,
    stale,
    error,
    selectedThreadId,
    selectThread,
    holdReorder,
    sendMessage,
    deleteMessage,
    deleteThread,
    saveRules,
    clearError,
  } = useMessagesData(navigator, initial, kernels, viewMode === "threads", injectedClient, initialThreadId, injectedContactsClient)

  const [drafts, setDrafts] = useState<ReadonlyMap<string, string>>(new Map())
  const showMessagesUi = Boolean((client || statusLoaded) && !(statusLoaded && !isSmsCapableKernel(status)))
  useFastTouchTap(
    windowRef,
    Boolean(compact && showMessagesUi),
    ".messages-thread-row, .messages-contact-item, [data-action='messages-open-rules'], [data-action='messages-compose'], [data-action='messages-compose-back'], [data-action='messages-thread-back']",
    ".messages-sidebar, .messages-contact-list",
  )
  const replyText = activeThread ? drafts.get(activeThread.thread_id) ?? "" : ""
  const setReplyText = (text: string) => {
    if (!activeThread) return
    setDrafts(previous => {
      const next = new Map(previous)
      if (text) next.set(activeThread.thread_id, text)
      else next.delete(activeThread.thread_id)
      return next
    })
  }
  const [composeTo, setComposeTo] = useState(initialPeer ?? "")
  const [composeBody, setComposeBody] = useState("")
  const [contactSearch, setContactSearch] = useState("")
  const [sending, setSending] = useState(false)

  // Consume each Contacts -> Message handoff once after the initial thread list settles, so
  // subsequent thread refreshes (incoming SMS, sends) never override the person's navigation.
  const consumedPeerRef = useRef<string | null>(null)
  useEffect(() => {
    if (!initialPeer || !threadsLoaded) return
    if (consumedPeerRef.current === initialPeer) return
    consumedPeerRef.current = initialPeer
    const targetDigits = digitsOnly(initialPeer)
    const existing = targetDigits
      ? threads.find(thread => {
        const peerDigits = digitsOnly(thread.peer)
        return peerDigits === targetDigits || (peerDigits.length >= 7 && targetDigits.length >= 7 && (peerDigits.endsWith(targetDigits) || targetDigits.endsWith(peerDigits)))
      })
      : undefined
    if (existing) {
      selectThread(existing.thread_id)
      setViewMode("threads")
    } else {
      setComposeTo(initialPeer)
      setViewMode("compose")
    }
  }, [initialPeer, threadsLoaded, threads, selectThread])

  const composeBodyRef = useRef<HTMLTextAreaElement | null>(null)
  const replyInputRef = useRef<HTMLInputElement | null>(null)
  const composeMicRef = useRef<HTMLButtonElement | null>(null)
  const replyMicRef = useRef<HTMLButtonElement | null>(null)
  const partialAnchor = useRef<{ target: string; start: number; end: number } | null>(null)
  const dictationAnchor = useRef<{ target: string; start: number; end: number } | null>(null)
  const selectedSetup = useRef(new Set<KernelId>())
  const [dictationProblem, setDictationProblem] = useState<string | null>(null)
  const [setupMenuOpen, setSetupMenuOpen] = useState(false)

  const dictationKernel = useDictationKernel(client?.kernelId ?? initial ?? kernels[0]?.id ?? null)
  const dictationTarget = viewMode === "compose"
    ? `messages:compose:${dictationKernel ?? ""}`
    : viewMode === "threads"
      ? `messages:reply:${activeThread?.thread_id ?? ""}`
      : `messages:${viewMode}`
  const latestDictation = useRef({ viewMode, activeThread, replyText, composeBody, dictationTarget })
  latestDictation.current = { viewMode, activeThread, replyText, composeBody, dictationTarget }

  useEffect(() => {
    setDictationProblem(null)
    setSetupMenuOpen(false)
  }, [dictationTarget])

  const fieldSelection = (field: HTMLInputElement | HTMLTextAreaElement | null, fallback: number) => ({
    start: field?.selectionStart ?? fallback,
    end: field?.selectionEnd ?? fallback,
  })

  const chooseDictationSetup = () => {
    if (!dictationKernel) return
    selectedSetup.current.add(dictationKernel)
    if (storage && principal) {
      const saved = storage.write(dictationSetupKey(principal, dictationKernel), "chosen")
      if (!saved.saved) reportUiError("dictation.setup-choice", saved.reason)
    }
  }

  const needsDictationSetup = () => {
    if (!dictationKernel || !navigator?.dictation) { openDictationSettings?.(dictationKernel); return }
    const key = dictationKernel
    const targetAtStart = dictationTarget
    void navigator.dictation.status(key).then(status => {
      if (latestDictation.current.dictationTarget !== targetAtStart) return
      const alreadyChosen = selectedSetup.current.has(key)
        || (storage && principal ? storage.read(dictationSetupKey(principal, key)) === "chosen" : false)
      if (!status.configured && !alreadyChosen) setSetupMenuOpen(true)
      else openDictationSettings?.(key)
    }, err => { if (latestDictation.current.dictationTarget === targetAtStart) reportUiError("dictation", err) })
  }

  const dictation = useDictation(
    {
      recorder: navigator?.dictation ? dictationRecorder : undefined,
      navigator: (navigator?.dictation ? navigator : {
        openViewLink: () => () => {},
        dictation: {
          status: () => Promise.reject(new Error("Dictation unavailable")),
          transcribe: () => Promise.reject(new Error("Dictation unavailable")),
          setService: () => Promise.reject(new Error("Dictation unavailable")),
          downloadModel: () => Promise.reject(new Error("Dictation unavailable")),
          setKey: () => Promise.reject(new Error("Dictation unavailable")),
        },
      }) as Pick<Navigator, "dictation" | "openViewLink">,
      kernelId: dictationKernel,
    },
    words => {
      const current = latestDictation.current
      const key = current.dictationTarget
      const isCompose = current.viewMode === "compose"
      const base = isCompose ? current.composeBody : current.replyText
      const field = isCompose ? composeBodyRef.current : replyInputRef.current
      const savedAnchor = partialAnchor.current?.target === key ? partialAnchor.current : dictationAnchor.current?.target === key ? dictationAnchor.current : null
      const rawAnchor = savedAnchor ?? fieldSelection(field, base.length)
      const anchor = { start: Math.min(rawAnchor.start, base.length), end: Math.min(rawAnchor.end, base.length) }
      partialAnchor.current = null
      dictationAnchor.current = null
      const inserted = insertDictatedWords(base, anchor, words)
      if (isCompose) {
        latestDictation.current = { ...current, composeBody: inserted.text }
        setComposeBody(inserted.text)
      } else {
        latestDictation.current = { ...current, replyText: inserted.text }
        setReplyText(inserted.text)
      }
    },
    message => {
      setDictationProblem(message)
      if (message) reportUiError("dictation", message)
    },
    dictationTarget,
    needsDictationSetup,
  )

  if (dictation.partialText && partialAnchor.current?.target !== dictationTarget) {
    const isCompose = viewMode === "compose"
    const base = isCompose ? composeBody : replyText
    const field = isCompose ? composeBodyRef.current : replyInputRef.current
    partialAnchor.current = { target: dictationTarget, ...fieldSelection(field, base.length) }
  } else if (dictation.phase === "idle") {
    partialAnchor.current = null
    dictationAnchor.current = null
  }

  const displayedComposeBody = viewMode === "compose" && dictation.partialText && partialAnchor.current?.target === dictationTarget
    ? insertDictatedWords(composeBody, partialAnchor.current, dictation.partialText).text
    : composeBody
  const displayedReplyText = viewMode !== "compose" && dictation.partialText && partialAnchor.current?.target === dictationTarget
    ? insertDictatedWords(replyText, partialAnchor.current, dictation.partialText).text
    : replyText

  const toggleFieldDictation = (field: HTMLInputElement | HTMLTextAreaElement | null, baseLength: number) => {
    if (dictation.phase === "idle") {
      const range = { target: dictationTarget, ...fieldSelection(field, baseLength) }
      dictationAnchor.current = range
      partialAnchor.current = range
    }
    if (compact) field?.blur()
    else field?.focus()
    dictation.toggle()
  }

  const cancelFieldDictation = () => {
    partialAnchor.current = null
    dictationAnchor.current = null
    setDictationProblem(null)
    dictation.cancel()
  }

  const dictationLivePhase = isDictationLive(dictation.phase) ? dictation.phase : null
  const dictationLive = dictationLivePhase !== null
  const micLabel = dictation.phase === "listening" ? "Stop microphone" : dictation.phase === "transcribing" ? "Transcribing" : "Use microphone"
  const dictationBanner = (dictationLivePhase !== null || dictationProblem) ? (
    <div className="messages-dictation-slot">
      {dictationLivePhase !== null ? (
        <DictationInlineControls
          phase={dictationLivePhase}
          levels={dictation.levels}
          levelFeed={dictation.levelFeed}
          cancelAction="messages-dictation-cancel"
          onCancel={cancelFieldDictation}
          stopAction="messages-dictation-stop"
          onStop={dictation.toggle}
        />
      ) : null}
      {dictationProblem ? (
        <DictationBanner
          problem={dictationProblem}
          actionLabel={dictation.canUnmuteMic ? "Unmute" : undefined}
          actionBusy={dictation.unmuting}
          onAction={dictation.canUnmuteMic ? () => { void dictation.unmuteAndRetry() } : undefined}
          onDismiss={() => setDictationProblem(null)}
        />
      ) : null}
    </div>
  ) : null

  const agentChoices = useMemo<readonly AgentChoice[]>(() => {
    const targetKernel = kernels.find(k => k.id === (client?.kernelId ?? initial)) ?? kernels[0]
    if (!targetKernel) return []
    const items: AgentChoice[] = []
    for (const project of targetKernel.projects) {
      for (const entry of project.rooms) {
        const roomTitle = entry.room.title || "Room"
        for (const agent of entry.room.agents ?? []) {
          items.push({
            sessionId: entry.room.id,
            agentId: agent.id,
            label: `${roomTitle} · ${agent.name || agent.id}`,
          })
        }
      }
    }
    return items
  }, [kernels, client?.kernelId, initial])

  const filteredContacts = useMemo(() => {
    const q = contactSearch.trim().toLowerCase()
    const flat = contacts.flatMap(c =>
      c.phones.map(p => ({ id: `${c.id}:${p.number}`, name: c.name, number: p.number, label: p.label })),
    )
    if (!q) return flat.slice(0, 30)
    return flat.filter(
      item => item.name.toLowerCase().includes(q) || item.number.toLowerCase().includes(q),
    ).slice(0, 30)
  }, [contacts, contactSearch])

  const flushDictationBeforeSend = async (isCompose: boolean): Promise<string | null> => {
    const targetAtStart = dictationTarget
    const visiblePartial = dictation.partialText
    const anchor = partialAnchor.current?.target === targetAtStart ? partialAnchor.current : null
    if (dictation.phase === "starting") {
      cancelFieldDictation()
      return isCompose ? composeBody : replyText
    }
    if (isDictationLive(dictation.phase)) {
      const finished = await dictation.finish()
      if (finished.cancelled || latestDictation.current.dictationTarget !== targetAtStart) return null
      const latestText = isCompose ? latestDictation.current.composeBody : latestDictation.current.replyText
      if (!finished.words && visiblePartial) {
        const fallback = anchor ?? { start: latestText.length, end: latestText.length }
        const inserted = insertDictatedWords(latestText, fallback, visiblePartial)
        if (isCompose) setComposeBody(inserted.text)
        else setReplyText(inserted.text)
        return inserted.text
      }
      return latestText
    }
    return isCompose ? composeBody : replyText
  }

  const handleSendReply = async () => {
    if (!client || !activeThread || activeThread.thread_id !== selectedThreadId || (!displayedReplyText.trim() && !dictationLive) || sending) return
    setSending(true)
    try {
      const textToSend = await flushDictationBeforeSend(false)
      if (!textToSend?.trim()) return
      const sent = await sendMessage(activeThread.thread_id, textToSend)
      if (sent) setReplyText("")
    } finally {
      setSending(false)
    }
  }

  const handleSendCompose = async () => {
    if (!composeTo.trim() || (!displayedComposeBody.trim() && !dictationLive) || sending) return
    setSending(true)
    try {
      const textToSend = await flushDictationBeforeSend(true)
      if (!textToSend?.trim()) return
      const sent = await sendMessage(composeTo.trim(), textToSend)
      if (sent) {
        setComposeTo("")
        setComposeBody("")
        setContactSearch("")
        setViewMode("threads")
      }
    } finally {
      setSending(false)
    }
  }

  const handleSaveRules = async (next: MessagesRules) => {
    setSending(true)
    try {
      return (await saveRules(next)) !== null
    } finally {
      setSending(false)
    }
  }

  if (!client && !statusLoaded) {
    return (
      <div className="messages-window" data-messages-window data-compact={compact ? "true" : "false"}>
        <PlaceholderView
          icon="messages"
          title="Messages"
          line="Connect a machine with a cellular modem to send and receive text messages."
          data-messages-disconnected
        />
      </div>
    )
  }

  if (statusLoaded && !isSmsCapableKernel(status)) {
    return (
      <div className="messages-window" data-messages-window data-compact={compact ? "true" : "false"}>
        <PlaceholderView
          icon="messages"
          title="Messages"
          line={error ?? "This machine has no SMS-capable cellular modem."}
          data-messages-unavailable
        />
      </div>
    )
  }

  const showSidebar = !compact || (viewMode === "threads" && !selectedThreadId)
  const showDetail = !compact || viewMode !== "threads" || Boolean(selectedThreadId)
  const showTopHeader = !compact || (viewMode === "threads" && !selectedThreadId)
  const nowMs = now()
  const textLocks = messages.map(message => message.text_locked)
  const textLock = textLocks.find(lock => lock === "vault") ?? textLocks.find(Boolean)

  return (
    <div ref={windowRef} className="messages-window" data-messages-window data-compact={compact ? "true" : "false"}>

      {!client && <div role="status" data-deferred-loading="true">Reconnecting…</div>}
      {showTopHeader ? (
        <header className="messages-header">
          <div className="messages-header-left">
            <h2 className="messages-title">Messages</h2>
            {status && status.unread_count > 0 ? (
              <span className="messages-unread-pill" data-messages-unread-badge>{status.unread_count}</span>
            ) : null}
          </div>
          <div className="messages-header-actions">
            <button
              type="button"
              className="messages-btn"
              data-action="messages-open-rules"
              onClick={() => setViewMode(mode => mode === "rules" ? "threads" : "rules")}
            >
              Rules
            </button>
            <button
              type="button"
              className="messages-btn messages-btn-primary"
              data-action="messages-compose"
              onClick={() => setViewMode("compose")}
            >
              New
            </button>
          </div>
        </header>
      ) : null}

      {error ? (
        <div className="messages-error-bar" role="alert" data-messages-error>
          <span>{error}</span>
          <button type="button" className="messages-btn" onClick={clearError}>Dismiss</button>
        </div>
      ) : null}

      {stale ? (
        <div className="messages-stale-note" role="status" data-messages-stale="true">
          Offline — showing last known conversations.
        </div>
      ) : null}

      <div className="messages-body">
        {showSidebar ? (
          <aside
            className="messages-sidebar"
            aria-label="Message threads"
            data-messages-thread-list
            onPointerDown={() => holdReorder(true)}
            onPointerUp={() => holdReorder(false)}
            onPointerCancel={() => holdReorder(false)}
          >
            {!threadsLoaded && threads.length === 0 ? (
              <div className="messages-empty" data-messages-threads-loading data-deferred-loading="true">
                Loading conversations…
              </div>
            ) : threads.length === 0 ? (
              <div className="messages-empty" data-messages-empty>
                No conversations yet. Tap New to send a text message.
              </div>
            ) : (
              threads.map(thread => (
                <OpenArea
                  key={thread.thread_id}
                  className="messages-thread-row"
                  disabled={!client}
                  data-thread-id={thread.thread_id}
                  data-selected={selectedThreadId === thread.thread_id ? "true" : "false"}
                  onClick={() => {
                    selectThread(thread.thread_id)
                    setViewMode("threads")
                  }}
                >
                  <div className="messages-thread-main">
                    <div className="messages-thread-name">{threadLabel(thread)}</div>
                    <div className="messages-thread-preview">{thread.text_locked ? "Locked text" : thread.last_message_preview}</div>
                  </div>
                  <div className="messages-thread-meta">
                    <span className="messages-time">{formatShortTime(thread.last_message_at_ms, nowMs)}</span>
                    {thread.unread_count > 0 ? (
                      <span className="messages-unread-pill" data-thread-unread={thread.unread_count}>
                        {thread.unread_count}
                      </span>
                    ) : null}
                  </div>
                </OpenArea>
              ))
            )}
          </aside>
        ) : null}

        {showDetail ? (
          viewMode === "rules" && status ? (
            <MessagesRulesPanel
              rules={status.rules}
              agents={agentChoices}
              busy={!client || sending}
              onSave={handleSaveRules}
              onBack={() => setViewMode("threads")}
            />
          ) : viewMode === "compose" ? (
            <section className="messages-main" data-messages-compose>
              <div className="messages-thread-header">
                <button
                  type="button"
                  className="messages-btn"
                  data-action="messages-compose-back"
                  onClick={() => setViewMode("threads")}
                >
                  Back
                </button>
                <div className="messages-thread-title-group">
                  <h3 className="messages-thread-title">New message</h3>
                </div>
              </div>
              <div className="messages-panel">
                <div className="messages-field">
                  <label className="messages-label" htmlFor="messages-to-input">To</label>
                  <input
                    id="messages-to-input"
                    type="tel"
                    className="messages-input"
                    data-messages-to-input
                    placeholder="Phone number"
                    value={contactSearch ? composeTo : formatPeer(composeTo)}
                    onChange={e => { setComposeTo(e.target.value); setContactSearch(e.target.value) }}
                  />
                </div>

                {filteredContacts.length > 0 ? (
                  <div className="messages-field">
                    <div className="messages-label">Contacts</div>
                    <div className="messages-contact-list" data-messages-contacts-picker>
                      {filteredContacts.map(item => (
                        <OpenArea
                          key={item.id}
                          className="messages-contact-item"
                          data-contact-number={item.number}
                          onClick={() => {
                            setComposeTo(item.number)
                            setContactSearch("")
                          }}
                        >
                          <span>{item.name}</span>
                          <span className="messages-time">{formatPeer(item.number)}</span>
                        </OpenArea>
                      ))}
                    </div>
                  </div>
                ) : null}

                <div className="messages-field">
                  <label className="messages-label" htmlFor="messages-compose-body">Message</label>
                  <textarea
                    ref={composeBodyRef}
                    id="messages-compose-body"
                    className="messages-input"
                    data-messages-compose-body
                    data-dictation-partial={viewMode === "compose" && dictation.partialText ? "true" : undefined}
                    rows={4}
                    placeholder="Write a message"
                    value={displayedComposeBody}
                    onChange={e => {
                      if (dictation.phase !== "idle") dictation.cancel()
                      partialAnchor.current = null
                      dictationAnchor.current = null
                      setDictationProblem(null)
                      setComposeBody(e.target.value)
                    }}
                  />
                </div>

                {dictationBanner}

                <div className="messages-compose-actions">
                  <ToolbarButton
                    ref={composeMicRef}
                    className={`messages-btn messages-mic-btn${dictationLive ? " active" : ""}`}
                    data-action="messages-compose-mic"
                    data-dictation-phase={dictation.phase}
                    label={micLabel}
                    aria-pressed={dictation.phase === "listening"}
                    aria-busy={dictation.phase === "transcribing" || undefined}
                    disabled={sending}
                    onClick={() => toggleFieldDictation(composeBodyRef.current, composeBody.length)}
                  >
                    <Icon name={dictation.phase === "listening" ? "stop" : "mic"} />
                  </ToolbarButton>
                  <button
                    type="button"
                    className="messages-btn messages-btn-primary"
                    data-action="messages-compose-send"
                    disabled={!client || sending || !composeTo.trim() || (!displayedComposeBody.trim() && !dictationLive)}
                    onClick={() => { void handleSendCompose() }}
                  >
                    {sending ? "Sending…" : "Send"}
                  </button>
                </div>
              </div>
            </section>
          ) : activeThread ? (
            <section className="messages-main" data-messages-thread-view={activeThread.thread_id}>
              <div className="messages-thread-header">
                {compact ? (
                  <button
                    type="button"
                    className="messages-btn"
                    data-action="messages-thread-back"
                    onClick={() => selectThread(null)}
                  >
                    Messages
                  </button>
                ) : null}
                <div className="messages-thread-title-group">
                  <h3 className="messages-thread-title">{threadLabel(activeThread)}</h3>
                  {activeThread.contact_name ? (
                    <div className="messages-thread-sub">{formatPeer(activeThread.peer)}</div>
                  ) : null}
                </div>
                <ThreadActions key={activeThread.thread_id} name={threadLabel(activeThread)} disabled={!client}
                  remove={() => { void deleteThread(activeThread.thread_id) }} />
              </div>

              {textLock ? (
                <div className="messages-locked-bar" data-messages-locked={textLock}>
                  <span>{textLock === "vault"
                    ? "Unlock the Vault to read the locked texts."
                    : "Some texts were locked with a Vault that is no longer here. They cannot be read."}</span>
                  {textLock === "vault" && onOpenVault && client ? (
                    <button type="button" className="messages-btn" data-action="messages-open-vault" onClick={() => onOpenVault(client.kernelId)}>Open Vault</button>
                  ) : null}
                </div>
              ) : null}

              <div className="messages-scroll" data-messages-message-list>
                {loadingMessages && messages.length === 0 ? (
                  <div className="messages-empty" data-deferred-loading="true">Loading messages…</div>
                ) : (
                  messages.map((msg, index) => (
                    <Fragment key={msg.message_id}>
                      {startsCluster(messages[index - 1]?.timestamp_ms, msg.timestamp_ms) && (
                        <time className="messages-time">{formatShortTime(msg.timestamp_ms, nowMs)}</time>
                      )}
                      <MessageBubble message={msg} newest={index === messages.length - 1} disabled={!client} remove={deleteMessage}>
                        {msg.sent_by === "agent" && (
                          <span className="messages-bubble-meta" data-agent-attribution>Sent by Agent</span>
                        )}
                        {msg.state === "sending" ? (
                          <span className="messages-bubble-meta" data-sending-message>Sending…</span>
                        ) : null}
                        {msg.state === "uncertain" ? (
                          <div className="messages-uncertain-row" data-uncertain-message>
                            <span>{msg.error_message || "Not confirmed yet. It may still arrive."}</span>
                          </div>
                        ) : null}
                        {msg.state === "failed" ? (
                          <div className="messages-failed-row" data-failed-message>
                            <span>{msg.error_message || "Not delivered."}</span>
                            {msg.text_locked ? null : (
                              <button
                                type="button"
                                className="messages-btn"
                                data-action="messages-retry"
                                disabled={!client || sending}
                                onClick={() => { void sendMessage(activeThread.thread_id, msg.body) }}
                              >
                                Retry
                              </button>
                            )}
                          </div>
                        ) : null}
                      </MessageBubble>
                    </Fragment>
                  ))
                )}
              </div>

              {activeThread.can_reply ? (
                <>
                  {dictationBanner}
                  <form
                    className="messages-composer"
                    onSubmit={e => {
                      e.preventDefault()
                      void handleSendReply()
                    }}
                  >
                    <input
                      ref={replyInputRef}
                      type="text"
                      className="messages-input"
                      data-messages-reply-input
                      data-dictation-partial={dictation.partialText ? "true" : undefined}
                      placeholder="Text message"
                      disabled={sending}
                      value={displayedReplyText}
                      onChange={e => {
                        if (dictation.phase !== "idle") dictation.cancel()
                        partialAnchor.current = null
                        dictationAnchor.current = null
                        setDictationProblem(null)
                        setReplyText(e.target.value)
                      }}
                    />
                    <ToolbarButton
                      ref={replyMicRef}
                      className={`messages-btn messages-mic-btn${dictationLive ? " active" : ""}`}
                      data-action="messages-reply-mic"
                      data-dictation-phase={dictation.phase}
                      label={micLabel}
                      aria-pressed={dictation.phase === "listening"}
                      aria-busy={dictation.phase === "transcribing" || undefined}
                      disabled={sending}
                      onClick={() => toggleFieldDictation(replyInputRef.current, replyText.length)}
                    >
                      <Icon name={dictation.phase === "listening" ? "stop" : "mic"} />
                    </ToolbarButton>
                    <button
                      type="submit"
                      className="messages-btn messages-btn-primary"
                      data-action="messages-reply-send"
                      disabled={!client || sending || (!displayedReplyText.trim() && !dictationLive)}
                    >
                      Send
                    </button>
                  </form>
                </>
              ) : (
                <div className="messages-readonly-bar" data-messages-readonly>
                  This sender cannot receive replies.
                </div>
              )}
            </section>
          ) : (
            <section className="messages-main">
              <div className="messages-empty" data-deferred-loading={selectedThreadId && loadingMessages ? "true" : undefined}>{selectedThreadId && loadingMessages ? "Loading messages…" : "Select a conversation or tap New to start one."}</div>
            </section>
          )
        ) : null}
      </div>
      {setupMenuOpen && dictationKernel && navigator?.dictation && (viewMode === "compose" ? composeMicRef.current : replyMicRef.current) ? (
        <DictationModelMenu
          trigger={(viewMode === "compose" ? composeMicRef.current : replyMicRef.current)!}
          ready={() => notify?.("Dictation on this machine is ready.")}
          dictation={navigator.dictation}
          kernelId={dictationKernel}
          close={() => setSetupMenuOpen(false)}
          chosen={chooseDictationSetup}
          settings={() => { setSetupMenuOpen(false); openDictationSettings?.(dictationKernel) }}
        />
      ) : null}
    </div>
  )
})
