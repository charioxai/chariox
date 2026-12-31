// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useMemo } from "react"
import type { Navigator } from "@chariox/terminal-domain"
import { useRoomTaskHistory, type TaskHistoryRoom } from "./data/use-room-task-history.js"
import { formatLocaleDateTime } from "./locale-format.js"
import "./press-styles.js"
import { useDelayedReveal } from "./programs/files/delayed-loading-mark.js"

export const RoomTaskHistory = memo(function RoomTaskHistory({ navigator, room, agents }: {
  readonly navigator: Navigator
  readonly room: TaskHistoryRoom
  readonly agents: readonly { readonly id: string; readonly name: string }[]
}) {
  const { tasks, loading, failed, loadOlder, retry } = useRoomTaskHistory(navigator, room)
  const showLoading = useDelayedReveal(loading)
  const agentNames = useMemo(() => {
    const names = new Map<string, string>()
    for (const { id, name } of agents) if (!names.has(id)) names.set(id, name)
    return names
  }, [agents])

  return <section className="workspace-surface room-history-view" aria-label="Work history" aria-busy={loading}
    onScroll={event => {
      const list = event.currentTarget
      if (list.scrollHeight - list.scrollTop - list.clientHeight < 120) loadOlder()
    }}>
    <div className="room-history-list">
      {tasks.map(task => <article className="room-history-card" key={task.work_id} data-finished-task={task.work_id}>
        <header>
          <span><strong>{agentNames.get(task.agent_id) ?? task.agent_id}</strong><small>{task.state === "completed" ? "Done" : "Cancelled"}</small></span>
          <time dateTime={new Date(task.last_progress_at_ms).toISOString()}>{formatLocaleDateTime(task.last_progress_at_ms)}</time>
        </header>
        {task.reason ? <p>{task.reason}</p> : null}
      </article>)}
      {failed ? <ActionButton kind="secondary" onClick={retry}>Retry loading history</ActionButton>
        : loading ? (showLoading ? <p role="status">Loading history…</p> : null)
        : tasks.length === 0 ? <p>No finished work</p> : null}
    </div>
  </section>
})
