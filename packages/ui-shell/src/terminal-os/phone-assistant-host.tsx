// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useCallback, useMemo, useState } from "react"
import { assistantKey, assistantStatusDot, type AgentStatus, type ClientStorage, type KernelId, type Navigator, type PersonAssistantRow } from "@chariox/terminal-domain"
import { AssistantThread } from "./assistants/assistant-thread.js"
import PhoneAssistantWindow from "./phone-assistant-window.js"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"

const PhoneAssistantHost = memo(function PhoneAssistantHost({ rows, navigator, storage, selectedId, openSequence, parkSequence = 0, focused, waitingSessions, roomBrowser, onOpenBrowserTab, onSelect, onClose }: {
  readonly rows: readonly PersonAssistantRow[]
  readonly navigator: Navigator
  readonly storage: ClientStorage
  readonly selectedId: string
  readonly focused: boolean
  readonly openSequence: number
  readonly parkSequence?: number
  readonly waitingSessions?: ReadonlySet<string>
  readonly roomBrowser?: RoomBrowserHost
  readonly onOpenBrowserTab?: (kernelId: KernelId, tabId: string) => void
  readonly onSelect: (id: string) => void
  readonly onClose: () => void
}) {
  const [liveStatus, setLiveStatus] = useState<{ readonly key: string; readonly status: AgentStatus } | null>(null)
  const onStatus = useCallback((status: AgentStatus) => {
    setLiveStatus(current => current?.key === selectedId && current.status === status ? current : { key: selectedId, status })
  }, [selectedId])
  const assistant = useMemo(() => rows.find(row => assistantKey(row) === selectedId), [rows, selectedId])
  const assistants = useMemo(() => rows.map(row => {
    const id = assistantKey(row)
    const baseStatus = row.unreachable
      ? "unreachable"
      : id === selectedId && liveStatus?.key === selectedId
        ? liveStatus.status
        : assistantStatusDot(row)
    const status = baseStatus !== "unreachable" && baseStatus !== "error"
      && row.session_id && waitingSessions?.has(`${row.kernel_id}\n${row.session_id}`)
      ? "waiting"
      : baseStatus
    return { id, name: row.name, machine: row.machine, status }
  }), [rows, selectedId, liveStatus, waitingSessions])
  if (!assistant) return null
  return <PhoneAssistantWindow assistants={assistants} selectedId={selectedId} storage={storage} openSequence={openSequence} parkSequence={parkSequence} onSelect={onSelect} onClose={onClose}>
    {visible => <AssistantThread assistant={assistant} navigator={navigator} compact
      focused={visible && focused} deskActive={visible} roomBrowser={roomBrowser} onOpenBrowserTab={onOpenBrowserTab} onStatus={onStatus} />}
  </PhoneAssistantWindow>
})

export default PhoneAssistantHost
