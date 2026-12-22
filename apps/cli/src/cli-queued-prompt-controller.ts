import { createSignal } from "solid-js"
import { reconcile } from "solid-js/store"

import type {
  RuntimeSession,
  TranscriptEntry,
} from "./cli-types.js"
import {
  cancelQueuedPrompt,
  steerQueuedPrompt,
} from "./prompt-runtime-api.js"
import {
  queuedPromptStripItemsForAgent,
  queuedPromptStripItemToTranscriptEntry,
  syncQueuedPromptTranscriptEntriesByAgentWithPreviews as syncQueuedPromptEntriesByAgent,
  syncQueuedPromptTranscriptEntriesForAgent as syncQueuedPromptEntriesForAgent,
  type QueuedPromptStripItem,
  type QueuedPromptStripStatusOverride,
} from "@chariox/kernel-client/queued-prompt-strip-state"
import {
  nextQueuedPromptSelectionId,
  selectedQueuedPromptIndex,
} from "@chariox/kernel-client/queued-prompt-selection"

import { syncActivePromptTranscriptEntriesForAgent } from "@chariox/kernel-client/active-prompt-transcript-state"
import { formatTranscriptPreview } from "@chariox/kernel-client/session-history-preview"

type AnyFn = (...args: any[]) => any

export type CliQueuedPromptControllerDeps = Record<string, any> & {
  appendSteeredPrompt: AnyFn
  applyResponseLayout: AnyFn
  applySessionState: AnyFn
  flashFooter: AnyFn
  formatError: AnyFn
  renderAgentInteractions: AnyFn
  replaceTranscriptEntries: AnyFn
  updateSessionChrome: AnyFn
}

function hasOwn<T extends object>(record: T | null | undefined, key: PropertyKey): boolean {
  return Boolean(record) && Object.prototype.hasOwnProperty.call(record, key)
}

export function createCliQueuedPromptController(deps: CliQueuedPromptControllerDeps) {
  const [selectedQueuedPromptIdsByAgent, setSelectedQueuedPromptIdsByAgent] =
    createSignal<Record<string, string>>({})
  const [queuedPromptStatusOverridesByAgent, setQueuedPromptStatusOverridesByAgent] =
    createSignal<Record<string, Record<string, QueuedPromptStripStatusOverride>>>({})
  const inFlightActions = new Set<string>()

  function syncQueuedPromptsForSession(session: RuntimeSession) {
    let changed = false
    const byAgent = syncQueuedPromptEntriesByAgent<TranscriptEntry>(deps.agentPaneEntries(), session)
    const agents = Array.isArray(session?.agents) ? session.agents : []
    for (const agent of agents) {
      const existingEntries = hasOwn(byAgent.entriesByAgent, agent.id)
        ? (byAgent.entriesByAgent[agent.id] ?? [])
        : []
      const active = syncActivePromptTranscriptEntriesForAgent<TranscriptEntry>(existingEntries, session, agent.id)
      if (active.changed) {
        byAgent.changed = true
        byAgent.entriesByAgent[agent.id] = active.entries
        byAgent.previews[agent.id] = formatTranscriptPreview(active.entries)
      }
    }
    if (byAgent.changed) {
      changed = true
      deps.setAgentPaneEntries(reconcile(byAgent.entriesByAgent))
      deps.setAgentPanePreviews((current: Record<string, unknown>) => ({
        ...current,
        ...byAgent.previews,
      }))
    }

    const visibleAgentId = deps.visibleTranscriptAgentId()
    if (!visibleAgentId) {
      if (changed) {
        deps.renderAgentInteractions()
        deps.applyResponseLayout()
      }
      return
    }
    const visibleSync = syncQueuedPromptEntriesForAgent<TranscriptEntry>(
      deps.transcriptEntryProjectionController.renderableEntries(),
      session,
      visibleAgentId,
    )
    const activeSync = syncActivePromptTranscriptEntriesForAgent<TranscriptEntry>(visibleSync.entries, session, visibleAgentId)
    if (visibleSync.changed || activeSync.changed) {
      changed = true
      deps.replaceTranscriptEntries(activeSync.entries, visibleAgentId)
    }
    if (changed) {
      deps.renderAgentInteractions()
      deps.applyResponseLayout()
    }
  }

  function handleQueuedPromptAction(entry: TranscriptEntry, action: "steer" | "cancel") {
    const queuedPrompt = entry.queuedPrompt
    if (!queuedPrompt) {
      return
    }
    if (action === "steer" ? !queuedPrompt.canSteer : !queuedPrompt.canCancel) {
      deps.flashFooter(
        action === "steer"
          ? queuedPrompt.steerDisabledReason ?? "Queued prompt steering is unavailable."
          : queuedPrompt.cancelDisabledReason ?? "Queued prompt cancellation is unavailable.",
        "info",
      )
      return
    }
    const attachment = deps.attachmentState()
    if (!attachment) {
      deps.flashFooter("No session attached.", "error")
      return
    }
    const sessionId = deps.sessionState().id
    const actionKey = `${sessionId}:${queuedPrompt.agentId}:${queuedPrompt.promptId}`
    if (inFlightActions.has(actionKey)) {
      return
    }
    inFlightActions.add(actionKey)
    const bindingStillCurrent = () => deps.sessionState()?.id === sessionId
      && deps.attachmentState()?.id === attachment.id

    void (async () => {
      // Let the request reach the socket before rebuilding a long queue's layout.
      const pendingLayout = setTimeout(() => {
        if (!bindingStillCurrent()) return
        updateQueuedPromptEntryStatus(
          queuedPrompt.agentId,
          queuedPrompt.promptId,
          action === "steer" ? "steering" : "cancelling",
        )
      }, 0)
      try {
        const payload = action === "steer"
          ? await steerQueuedPrompt(
            deps.client,
            sessionId,
            attachment.id,
            queuedPrompt.agentId,
            queuedPrompt.promptId,
          )
          : await cancelQueuedPrompt(
            deps.client,
            sessionId,
            attachment.id,
            queuedPrompt.agentId,
            queuedPrompt.promptId,
          )
        if (!bindingStillCurrent()) {
          updateQueuedPromptStatusOverride(queuedPrompt.agentId, queuedPrompt.promptId, "queued")
          return
        }
        if (action === "steer") {
          deps.appendSteeredPrompt(entry.text, queuedPrompt.agentId, {
            promptId: payload.prompt.id,
            sourceAttachmentId: entry.sourceAttachmentId,
            promptOrigin: queuedPrompt.promptOrigin,
          })
        }
        updateQueuedPromptStatusOverride(queuedPrompt.agentId, queuedPrompt.promptId, "queued")
        deps.updateSessionChrome()
      } catch (error) {
        if (!bindingStillCurrent()) {
          updateQueuedPromptStatusOverride(queuedPrompt.agentId, queuedPrompt.promptId, "queued")
          return
        }
        updateQueuedPromptEntryStatus(
          queuedPrompt.agentId,
          queuedPrompt.promptId,
          "queued",
          queuedPrompt,
        )
        deps.flashFooter(deps.formatError(error), "error")
      } finally {
        clearTimeout(pendingLayout)
        inFlightActions.delete(actionKey)
      }
    })()
  }

  function handleQueuedPromptStripAction(item: QueuedPromptStripItem, action: "steer" | "cancel") {
    handleQueuedPromptAction(queuedPromptStripItemToTranscriptEntry(item), action)
  }

  function queuedPromptStripItemsForAgentId(agentId: string | null | undefined): QueuedPromptStripItem[] {
    const paneEntries = deps.agentPaneEntries()
    const entries = agentId && hasOwn(paneEntries, agentId) ? (paneEntries[agentId] ?? []) : []
    return queuedPromptStripItemsForAgent(
      deps.sessionState(),
      entries,
      agentId,
      queuedPromptStatusOverridesForAgent(agentId),
    )
  }

  function selectedQueuedPromptIndexForAgent(agentId: string | null | undefined): number {
    if (!agentId) {
      return -1
    }
    const selectedByAgent = selectedQueuedPromptIdsByAgent()
    return selectedQueuedPromptIndex(
      queuedPromptStripItemsForAgentId(agentId),
      hasOwn(selectedByAgent, agentId) ? selectedByAgent[agentId] : undefined,
    )
  }

  function handleQueuedPromptStripKey(event: {
    name?: string
    eventType?: string
    ctrl?: boolean
    meta?: boolean
    alt?: boolean
    shift?: boolean
    preventDefault?: () => void
    stopPropagation?: () => void
  }) {
    if (
      !deps.isAttached()
      || deps.commandCenterOpen()
      || event.eventType === "release"
      || event.ctrl
      || event.meta
      || event.shift
      || !event.alt
    ) {
      return false
    }
    const agentId = deps.focusedAgentId()
    if (!agentId) {
      return false
    }
    const selectionDelta = event.name === "down" || event.name === "j"
      ? 1
      : event.name === "up" || event.name === "k"
        ? -1
        : null
    if (selectionDelta !== null) {
      if (!selectQueuedPromptByDelta(agentId, selectionDelta)) {
        return false
      }
      event.preventDefault?.()
      event.stopPropagation?.()
      return true
    }
    const action = event.name === "s"
      ? "steer"
      : event.name === "c"
        ? "cancel"
        : null
    if (!action) {
      return false
    }
    const items = queuedPromptStripItemsForAgentId(agentId)
    const selectedByAgent = selectedQueuedPromptIdsByAgent()
    const currentSelectedId = hasOwn(selectedByAgent, agentId) ? selectedByAgent[agentId] : undefined
    const selectedIndex = selectedQueuedPromptIndex(items, currentSelectedId)
    const item = selectedIndex >= 0 ? items[selectedIndex] : undefined
    if (!item) {
      return false
    }
    if (currentSelectedId !== item.promptId) {
      setSelectedQueuedPromptIdsByAgent((current) => ({
        ...current,
        [agentId]: item.promptId,
      }))
    }
    event.preventDefault?.()
    event.stopPropagation?.()
    handleQueuedPromptStripAction(item, action)
    return true
  }

  function queuedPromptStatusOverridesForAgent(agentId: string | null | undefined): QueuedPromptStripStatusOverride[] {
    if (!agentId) return []
    const allOverrides = queuedPromptStatusOverridesByAgent()
    return hasOwn(allOverrides, agentId) ? Object.values(allOverrides[agentId] ?? {}) : []
  }

  function selectQueuedPromptByDelta(agentId: string, delta: number): boolean {
    const items = queuedPromptStripItemsForAgentId(agentId)
    const selectedByAgent = selectedQueuedPromptIdsByAgent()
    const currentSelectedId = hasOwn(selectedByAgent, agentId) ? selectedByAgent[agentId] : undefined
    const nextPromptId = nextQueuedPromptSelectionId(items, currentSelectedId, delta)
    if (!nextPromptId) {
      return false
    }
    setSelectedQueuedPromptIdsByAgent((current) => ({
      ...current,
      [agentId]: nextPromptId,
    }))
    deps.renderAgentInteractions()
    deps.applyResponseLayout()
    return true
  }

  function updateQueuedPromptEntryStatus(
    agentId: string,
    promptId: string,
    status: "queued" | "steering" | "cancelling",
    restoreFrom?: NonNullable<TranscriptEntry["queuedPrompt"]>,
  ) {
    updateQueuedPromptStatusOverride(agentId, promptId, status)
    const updateEntries = (currentEntries: TranscriptEntry[]) => currentEntries.map((candidate) => {
      if (candidate.queuedPrompt?.agentId !== agentId || candidate.queuedPrompt.promptId !== promptId) {
        return candidate
      }
      if (status === "queued") {
        const steerDisabled = restoreFrom ? restoreFrom.steerDisabled : candidate.queuedPrompt.steerDisabled
        return {
          ...candidate,
          queuedPrompt: {
            ...candidate.queuedPrompt,
            status: "queued",
            steerDisabled,
            canSteer: restoreFrom ? restoreFrom.canSteer : !steerDisabled,
            canCancel: restoreFrom ? restoreFrom.canCancel : true,
            steerDisabledReason: restoreFrom
              ? restoreFrom.steerDisabledReason
              : (steerDisabled ? candidate.queuedPrompt.steerDisabledReason : undefined),
            cancelDisabledReason: restoreFrom ? restoreFrom.cancelDisabledReason : undefined,
          },
        }
      }
      return {
        ...candidate,
        queuedPrompt: {
          ...candidate.queuedPrompt,
          status,
          steerDisabled: candidate.queuedPrompt.steerDisabled,
          canSteer: false,
          canCancel: false,
          steerDisabledReason: "This prompt is no longer waiting in the queue.",
          cancelDisabledReason: "This prompt is no longer waiting in the queue.",
        },
      }
    })
    if (deps.visibleTranscriptAgentId() === agentId) {
      deps.replaceTranscriptEntries(
        updateEntries(deps.transcriptEntryProjectionController.renderableEntries()),
        agentId,
      )
    }
    deps.setAgentTranscriptEntries(agentId, updateEntries(deps.currentAgentPaneEntries(agentId)))
    deps.renderAgentInteractions()
    deps.applyResponseLayout()
  }

  function updateQueuedPromptStatusOverride(
    agentId: string,
    promptId: string,
    status: "queued" | "steering" | "cancelling",
  ) {
    setQueuedPromptStatusOverridesByAgent((current) => {
      const next = { ...current }
      const existingForAgent = hasOwn(next, agentId) ? next[agentId] : undefined
      const agentOverrides = { ...(existingForAgent ?? {}) }
      if (status === "queued") {
        delete agentOverrides[promptId]
      } else {
        const pendingReason = status === "steering"
          ? "This prompt is currently being steered."
          : "This prompt is currently being cancelled."
        agentOverrides[promptId] = {
          promptId,
          agentId,
          status,
          steerDisabled: true,
          canSteer: false,
          canCancel: false,
          steerDisabledReason: pendingReason,
          cancelDisabledReason: pendingReason,
        }
      }
      if (Object.keys(agentOverrides).length === 0) {
        delete next[agentId]
      } else {
        next[agentId] = agentOverrides
      }
      return next
    })
  }

  return {
    syncQueuedPromptsForSession,
    handleQueuedPromptAction,
    handleQueuedPromptStripAction,
    queuedPromptStripItemsForAgentId,
    selectedQueuedPromptIndexForAgent,
    handleQueuedPromptStripKey,
  }
}
