// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useCallback, useMemo, useState } from "react"
import { assistantKey, assistantStatusDot, type AgentStatus, type ClientStorage, type KernelId, type Navigator, type PersonAssistantRow } from "@chariox/terminal-domain"
import { AssistantThread } from "./assistants/assistant-thread.js"
import PhoneAssistantWindow from "./phone-assistant-window.js"
import type { FloatingMode } from "./phone-floating-window.js"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"

export interface PhoneFloatingRoomAgent {
  readonly key: string
  readonly kernelId: KernelId
  readonly sessionId: string
  readonly agentId: string
  readonly name: string
  readonly roomName: string
  readonly machine: string
  readonly status: AgentStatus
}

const PhoneAssistantHost = memo(function PhoneAssistantHost({ rows, roomAgent = null, navigator, storage, selectedId, openSequence, parkSequence = 0, initialMode = "mini", focused, roomBrowser, onOpenBrowserTab, onModeChange, onSelect, onClose }: {
  readonly rows: readonly PersonAssistantRow[]
  readonly roomAgent?: PhoneFloatingRoomAgent | null
  readonly navigator: Navigator
  readonly storage: ClientStorage
  readonly selectedId: string
  readonly focused: boolean
  readonly openSequence: number
  readonly parkSequence?: number
  readonly initialMode?: FloatingMode
  readonly roomBrowser?: RoomBrowserHost
  readonly onOpenBrowserTab?: (kernelId: KernelId, tabId: string) => void
  readonly onModeChange?: (mode: FloatingMode) => void
  readonly onSelect: (id: string) => void
  readonly onClose: () => void
}) {
  const [liveStatus, setLiveStatus] = useState<{ readonly key: string; readonly status: AgentStatus } | null>(null)
  const onStatus = useCallback((status: AgentStatus) => {
    setLiveStatus(current => current?.key === selectedId && current.status === status ? current : { key: selectedId, status })
  }, [selectedId])
  const assistant = useMemo(() => {
    if (roomAgent) {
      return {
        id: roomAgent.agentId,
        name: roomAgent.name,
        kernel_id: roomAgent.kernelId,
        machine: roomAgent.machine,
        session_id: roomAgent.sessionId,
        agent_id: roomAgent.agentId,
        is_default: false,
        status: roomAgent.status,
      } as PersonAssistantRow
    }
    return rows.find(row => assistantKey(row) === selectedId)
  }, [rows, roomAgent, selectedId])
  const assistants = useMemo(() => {
    if (roomAgent) {
      const status = liveStatus?.key === selectedId ? liveStatus.status : roomAgent.status
      return [{ id: selectedId, name: roomAgent.name, room: roomAgent.roomName || null, machine: roomAgent.machine, status }]
    }
    return rows.map(row => {
      const id = assistantKey(row)
      // Row 2995: authoritative assistant activity (live thread or kernel AssistantView);
      // never infer Waiting from session-wide passkey prompts so a helper's approval leaves an idle root Idle.
      const status = row.unreachable
        ? "unreachable"
        : id === selectedId && liveStatus?.key === selectedId
          ? liveStatus.status
          : assistantStatusDot(row)
      return { id, name: row.name, machine: row.machine, status }
    })
  }, [rows, roomAgent, selectedId, liveStatus])
  if (!assistant) return null
  return <PhoneAssistantWindow assistants={assistants} selectedId={selectedId} storage={storage} openSequence={openSequence} parkSequence={parkSequence} initialMode={initialMode} canSwitch={!roomAgent} onModeChange={onModeChange} onSelect={onSelect} onClose={onClose}>
    {visible => <AssistantThread assistant={assistant} navigator={navigator} compact
      focused={visible && focused} deskActive={visible} roomBrowser={roomBrowser} onOpenBrowserTab={onOpenBrowserTab} onStatus={onStatus} />}
  </PhoneAssistantWindow>
})

export default PhoneAssistantHost
