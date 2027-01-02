// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState, useSyncExternalStore } from "react"
import { finishedRoomWorkResource, type Navigator, type RoomSession } from "@chariox/terminal-domain"
import { pollDone, pollWhileVisible } from "../visible-poll.js"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"

export type TaskHistoryRoom = Pick<RoomSession, "kernelId" | "roomId" | "knownSessionState"> & {
  readonly state: Pick<RoomSession["state"], "subscribe">
}

const HISTORY_RETRY_FLOOR_MS = 1_000

const completedRevisionCache = new WeakMap<readonly unknown[], string>()

function completedTasksRevision(room: TaskHistoryRoom): string {
  const raw = room.knownSessionState() as {
    SessionState?: { session?: { agent_work?: { work_id: string; state: string; revision: number }[] } }
  } | null
  const work = raw?.SessionState?.session?.agent_work
  if (!work || work.length === 0) return ""
  const cached = completedRevisionCache.get(work)
  if (cached !== undefined) return cached
  const entries: string[] = []
  for (const task of work) {
    if (task.state === "completed" || task.state === "cancelled") {
      entries.push(JSON.stringify([task.work_id, task.revision]))
    }
  }
  const revision = entries.length > 0 ? entries.sort().join(",") : ""
  completedRevisionCache.set(work, revision)
  return revision
}

function useFinishedPage(navigator: Navigator, room: TaskHistoryRoom, before: number | null, revision: string, retry: number, enabled: boolean) {
  const store = useDataStore()
  const { kernelId, roomId } = room
  const [next, setNext] = useState<number | null>(null)
  const [loading, setLoading] = useState(enabled)
  const [failed, setFailed] = useState(false)

  useEffect(() => {
    if (!enabled) return
    let current = true
    setLoading(true)
    setFailed(false)
    const params = { roomId }
    const remembered = () => {
      const view = store.view(finishedRoomWorkResource, kernelId, params)
      return view.state === "data" ? view.data : []
    }
    const readPage = async (before: number | null) => {
      const reply = await navigator.requestKernel(kernelId, { ListFinishedRoomWork: { session_id: roomId, before } })
      const page = (reply as { FinishedRoomWork?: { work?: unknown; next_before: number | null } }).FinishedRoomWork
      const tasks = finishedRoomWorkResource.sanitize(page?.work)
      const cursor = page?.next_before
      if (!tasks || cursor === undefined || cursor !== null && (!Number.isSafeInteger(cursor) || cursor < 1 || (before !== null && cursor >= before))) {
        throw new Error("The machine did not return a finished-task page.")
      }
      return { tasks, cursor }
    }
    const read = async () => {
      const head = before === null
      const known = new Set(head ? remembered().map(task => task.work_id) : [])
      let page = await readPage(before)
      const tasks = [...page.tasks]
      // Bridge a refreshed head to the remembered rows before publishing it.
      // The separate older-page request keeps its cursor for the next scroll.
      while (current && page.cursor !== null && known.size > 0 && !page.tasks.some(task => known.has(task.work_id))) {
        page = await readPage(page.cursor)
        tasks.push(...page.tasks)
      }
      if (!current) return
      const previous = remembered()
      const [first, rest] = head ? [tasks, previous] : [previous, tasks]
      const byId = new Map(first.map(task => [task.work_id, task]))
      for (const task of rest) if (!byId.has(task.work_id)) byId.set(task.work_id, task)
      store.put(finishedRoomWorkResource, kernelId, params, [...byId.values()])
      setNext(page.cursor)
    }
    const stop = pollWhileVisible(async () => {
      try {
        await read()
        if (current) setLoading(false)
        return pollDone
      } catch (error) {
        if (!current) return pollDone
        setLoading(false)
        // Keep the loaded rows visible while retrying a completion refresh. Each revision owns its retry.
        if (before === null && store.view(finishedRoomWorkResource, kernelId, params).state === "data") {
          throw error
        }
        setFailed(true)
        return pollDone
      }
    }, { intervalMs: HISTORY_RETRY_FLOOR_MS })
    return () => { current = false; stop() }
  }, [store, navigator, kernelId, roomId, before, revision, retry, enabled])

  return { next, loading, failed }
}

export function useRoomTaskHistory(navigator: Navigator, room: TaskHistoryRoom) {
  const data = useResource(finishedRoomWorkResource, room.kernelId, { roomId: room.roomId })
  const revision = useSyncExternalStore(room.state.subscribe, () => completedTasksRevision(room))
  const [before, setBefore] = useState<number | null>(null)
  const [headRetry, setHeadRetry] = useState(0)
  const [olderRetry, setOlderRetry] = useState(0)
  // Completion refreshes the first page without changing the cursor used for older pages.
  const head = useFinishedPage(navigator, room, null, revision, headRetry, true)
  const older = useFinishedPage(navigator, room, before, "", olderRetry, before !== null)
  const page = before === null ? head : older
  const headFailed = head.failed && data.state !== "data"

  function loadOlder() {
    if (!page.loading && !older.failed && page.next !== null) setBefore(page.next)
  }
  return {
    tasks: data.state === "data" ? data.data : [],
    loading: older.loading || head.loading && data.state !== "data",
    failed: older.failed || headFailed,
    loadOlder,
    retry: () => { if (older.failed) setOlderRetry(attempt => attempt + 1); else setHeadRetry(attempt => attempt + 1) },
  }
}
