// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared single-assistant thread body for Desktop (Row 1135) and Phone (Row 1136).
// Reuses Room's AgentPane directly so an assistant's thread is visually and behaviorally identical to a Room panel.
import { memo, useEffect, useMemo, useRef, useState } from "react"
import {
  assistantKey, assistantStatusDot, createStore,
  type AgentStatus, type KernelId, type Navigator, type PersonAssistantRow, type RoomAgent, type RoomSession, type RoomState, type RoomTranscript,
} from "@chariox/terminal-domain"
import type { WindowTab } from "@chariox/terminal-os-model"
import { AgentPane } from "../agent-pane.js"
import type { InteractionBrowser } from "../interaction-browser-region.js"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { useStore } from "../use-store.js"

export interface AssistantThreadProps {
  readonly assistant: PersonAssistantRow
  readonly navigator: Navigator
  /** Window tab when hosted in Desktop's Assistants window; optional for Phone's floating overlay. */
  readonly tab?: WindowTab
  readonly focused: boolean
  readonly deskActive?: boolean
  /** Phone mini floating window: draw a smaller initial transcript tail so Frame 1 lays out fewer off-screen blocks. */
  readonly compact?: boolean
  /** Optional pre-built RoomSession (used by drills/tests before Row 1134 wires live assistant sessions). */
  readonly session?: RoomSession | null
  readonly roomBrowser?: RoomBrowserHost
  readonly onOpenBrowserTab?: (kernelId: KernelId, tabId: string) => void
  readonly onFocus?: () => void
  /** Reports the connected RoomSession agent's live run status (working, waiting, unread, error, idle). */
  readonly onStatus?: (status: AgentStatus) => void
}

export const AssistantThread = memo(function AssistantThread({
  assistant, navigator, tab: providedTab, focused, deskActive = true, compact = false, session: providedSession = null, roomBrowser, onOpenBrowserTab, onFocus, onStatus,
}: AssistantThreadProps) {
  const tab = useMemo<WindowTab>(
    () => providedTab ?? { id: `assistant-overlay:${assistantKey(assistant)}`, title: assistant.name, kind: "feature", feature: { id: "assistants", assistantKey: assistantKey(assistant) } },
    [providedTab, assistant],
  )
  const liveSessionId = assistant.session_id ?? null
  const liveAgentId = assistant.agent_id ?? null
  const sessionKey = !providedSession && liveSessionId && liveAgentId
    ? `${assistant.kernel_id}\0${liveSessionId}\0${liveAgentId}`
    : null
  const [, reopen] = useState(0)
  const openedRef = useRef<{ readonly key: string; readonly navigator: Navigator; readonly room: RoomSession; closed: boolean } | null>(null)
  // Open the live RoomSession synchronously on first render (hydrating any remembered transcript from DataStore)
  // so AgentPane mounts once instead of mounting with a stub and re-committing synchronously in useLayoutEffect.
  if (sessionKey && (!openedRef.current || openedRef.current.key !== sessionKey || openedRef.current.navigator !== navigator || openedRef.current.closed)) {
    openedRef.current = {
      key: sessionKey,
      navigator,
      room: navigator.openRoom(assistant.kernel_id, liveSessionId!, liveAgentId!),
      closed: false,
    }
  }
  const activeEntry = sessionKey && openedRef.current?.key === sessionKey && openedRef.current.navigator === navigator
    ? openedRef.current
    : null
  const openedSession = activeEntry?.room ?? null

  useEffect(() => {
    if (!activeEntry) return
    if (activeEntry.closed) {
      reopen(count => count + 1)
      return
    }
    return () => {
      activeEntry.closed = true
      void activeEntry.room.close()
    }
  }, [activeEntry])

  const stubSession = useMemo(
    () => (providedSession || openedSession ? null : createStubAssistantSession(assistant)),
    [providedSession, openedSession, assistant],
  )

  const session = providedSession ?? openedSession ?? stubSession
  if (!session) return null

  const live = session !== stubSession
  return (
    <ConnectedAssistantThread
      assistant={assistant}
      navigator={navigator}
      tab={tab}
      session={session}
      focused={focused}
      deskActive={deskActive}
      compact={compact}
      roomBrowser={roomBrowser}
      onOpenBrowserTab={onOpenBrowserTab}
      onFocus={onFocus}
      onStatus={live ? onStatus : undefined}
    />
  )
})

const ConnectedAssistantThread = memo(function ConnectedAssistantThread({
  assistant, navigator, tab, session, focused, deskActive, compact, roomBrowser, onOpenBrowserTab, onFocus, onStatus,
}: {
  readonly assistant: PersonAssistantRow
  readonly navigator: Navigator
  readonly tab: WindowTab
  readonly session: RoomSession
  readonly focused: boolean
  readonly deskActive: boolean
  readonly compact: boolean
  readonly roomBrowser?: RoomBrowserHost
  readonly onOpenBrowserTab?: (kernelId: KernelId, tabId: string) => void
  readonly onFocus?: () => void
  readonly onStatus?: ((status: AgentStatus) => void) | undefined
}) {
  const state = useStore(session.state)
  useEffect(() => {
    session.showing(deskActive)
  }, [session, deskActive])
  const fallbackAgent = useMemo(() => roomAgentForAssistant(assistant), [assistant])
  const liveAgent = useMemo(
    () => state.agents.find(candidate => candidate.id === (assistant.agent_id ?? assistant.id)) ?? state.agents[0] ?? null,
    [state.agents, assistant.agent_id, assistant.id],
  )
  const agent = liveAgent ?? fallbackAgent
  const transcript = state.transcripts[agent.id]
  const cardOwnerById = useMemo(
    () => new Map(state.interactions.map(item => [item.id, item.agentId ?? item.relatedAgentId ?? null])),
    [state.interactions],
  )
  const ownsCard = (id: string, ownerAgentId: string | null | undefined, shownInAgentId: string | null | undefined) => {
    if (!liveAgent) return false
    const owner = ownerAgentId || cardOwnerById.get(id) || null
    return owner ? owner === liveAgent.id : shownInAgentId === liveAgent.id
  }
  const waitingForPerson = liveAgent !== null && (
    (liveAgent.interactions?.some(item => ownsCard(item.id, item.agentId, item.shownInAgentId ?? liveAgent.id)) ?? false)
    || state.decisions.some(decision => ownsCard(decision.id, decision.agentId, decision.shownInAgentId))
    || state.interactions.some(interaction => ownsCard(interaction.id, interaction.agentId ?? interaction.relatedAgentId, interaction.shownInAgentId))
  )
  // Row 2995: working wins while a turn runs; card placement stays separate from activity.
  const liveStatus: AgentStatus | undefined = liveAgent
    ? (waitingForPerson && liveAgent.status !== "working" && liveAgent.status !== "error" && liveAgent.status !== "unreachable"
      ? "waiting"
      : liveAgent.status)
    : undefined
  const effectiveAgent = useMemo<RoomAgent>(
    () => (liveStatus && liveStatus !== agent.status ? { ...agent, status: liveStatus } : agent),
    [agent, liveStatus],
  )
  useEffect(() => {
    if (!onStatus || !liveStatus || state.phase !== "ready") return
    onStatus(liveStatus)
  }, [onStatus, liveStatus, state.phase])

  const interactionBrowser = useMemo<InteractionBrowser | undefined>(
    () => roomBrowser ? {
      host: roomBrowser,
      kernelId: assistant.kernel_id,
      room: { roomId: session.roomId, attachment: () => session.attachment() },
      openFullTab: tabId => { onOpenBrowserTab?.(assistant.kernel_id, tabId) },
    } : undefined,
    [roomBrowser, assistant.kernel_id, session, onOpenBrowserTab],
  )
  const showPage = useMemo(
    () => roomBrowser && onOpenBrowserTab ? (tabId: string) => { onOpenBrowserTab(assistant.kernel_id, tabId) } : undefined,
    [roomBrowser, onOpenBrowserTab, assistant.kernel_id],
  )

  return (
    <div
      className="assistants-thread-host room-canvas"
      data-assistant-thread={assistantKey(assistant)}
      data-assistant-machine={assistant.kernel_id}
    >
      <AgentPane
        key={`${assistant.kernel_id}:${session.roomId}:${effectiveAgent.id}`}
        windowTab={() => tab}
        navigator={navigator}
        kernelId={assistant.kernel_id}
        roomId={session.roomId}
        agent={effectiveAgent}
        decisions={state.decisions}
        interactionBrowser={interactionBrowser}
        showPage={showPage}
        transcript={transcript}
        session={session}
        active
        focused={focused}
        deskActive={deskActive}
        initialTranscriptParts={compact ? 4 : undefined}
        ready={state.phase === "ready"}
        onFocus={onFocus}
      />
    </div>
  )
})

function roomAgentForAssistant(assistant: PersonAssistantRow): RoomAgent {
  return {
    id: assistant.agent_id ?? assistant.id,
    name: assistant.name,
    provider: assistant.provider,
    model: assistant.model,
    effort: assistant.effort ?? "default",
    mode: "build",
    permission: "yolo",
    status: assistantStatusDot(assistant),
    unread: assistant.status === "done",
    hidden: false,
    banners: [],
  }
}

/** Lightweight read-only RoomSession backed by an assistant's metadata until Row 1134 provides its hidden Room. */
export function createStubAssistantSession(
  assistant: PersonAssistantRow,
  initialTranscript?: RoomTranscript,
): RoomSession {
  const agent = roomAgentForAssistant(assistant)
  const roomId = assistant.session_id ?? `assistant-thread:${assistant.id}`
  const transcript: RoomTranscript = initialTranscript ?? {
    revision: "assistant-stub-0",
    turns: [],
    cursor: null,
    paging: false,
    error: null,
    blobs: {},
    blobErrors: {},
    loadingBlobs: [],
  }
  const state = createStore<RoomState>({
    refreshing: false,
    phase: "ready",
    title: assistant.name,
    setup: [],
    viewerOwnsRoom: false,
    collaborators: [],
    agents: [agent],
    interactions: [],
    decisions: [],
    sudoWindows: [],
    transcripts: { [agent.id]: transcript },
    error: null,
  })
  const stops = createStore<{ readonly waits: readonly string[]; readonly wakes: readonly string[] }>({ waits: [], wakes: [] })
  const unavailable = (action: string) => Promise.reject(new Error(`${action} waits for assistant machine software (Row 1134).`))
  return {
    kernelId: assistant.kernel_id,
    roomId,
    state,
    stops,
    answerInteraction: async () => ({ answered: false, reason: "Assistant thread is not connected yet." }),
    controlSudo: async () => ({ done: false, reason: "Assistant thread is not connected yet." }),
    cancelWait: async () => ({ done: false, reason: "Assistant thread is not connected yet." }),
    cancelWake: async () => ({ done: false, reason: "Assistant thread is not connected yet." }),
    respondToInteraction: async () => "closed",
    grantAppFile: () => unavailable("File grant"),
    acceptAppHostAction: () => unavailable("App action"),
    saveAppFileExport: () => unavailable("File export"),
    inspectAppConfirmationInput: () => unavailable("Confirmation details"),
    revokeSudo: async () => {},
    retrySetup: async () => {},
    dismissSetup: async () => {},
    readImage: () => unavailable("Image read"),
    readVisual: () => unavailable("Visual read"),
    pageOlder: async () => {},
    holdPlace: () => () => {},
    followAgents: () => ({ update: () => {}, release: () => {} }),
    loadBlob: async () => {},
    showing: () => {},
    refresh: async () => {},
    opened: async () => {},
    refreshHistory: async () => {},
    knownSessionState: () => null,
    knownSessionStateReadOrder: () => 0,
    sessionState: async () => null,
    attachment: () => null,
    presentOutput: async () => ({ acknowledged: true }),
    close: async () => {},
  }
}
