// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useMemo, useRef, useState } from "react"
import { connectionGraceMs, refusedByKernel, type KernelId, type OutlineKernel } from "@chariox/terminal-domain"
import { useKeyedAction } from "./use-action.js"

/** The kernel store keeps a link "connected" for connectionGraceMs after it dropped, so a hot reload that reconnects inside the grace never shows as a drop:
 * a restart that was not seen to drop is finished once the grace has passed and the kernel is connected. */
const defaultSettleMs = connectionGraceMs + 1_000
/** How long a restart is waited for before the row stops saying so (a kernel that did not come back says so itself, as Offline). */
const restartWaitMs = 60_000

/** Restart a machine's kernel (row 551). The request is a hot reload: the kernel answers once it is prepared and then stops; its row says
 * "Restarting…" until the kernel is connected again after it was seen to drop, or, when it was not seen to drop, once the grace has passed. */
export function useKernelRestart(kernels: readonly Pick<OutlineKernel, "id" | "connectivity">[], restart: ((id: KernelId) => Promise<void>) | undefined, settleMs = defaultSettleMs) {
  const [waiting, setWaiting] = useState<ReadonlyMap<KernelId, number>>(new Map())
  const [tick, setTick] = useState(0)
  const [refused, setRefused] = useState<ReadonlySet<KernelId>>(new Set())
  const left = useRef(new Set<KernelId>())
  const timers = useRef(new Map<KernelId, ReturnType<typeof setTimeout>>())
  const unmounted = useRef(false)
  const clearTimer = (id: KernelId) => {
    const existing = timers.current.get(id)
    if (existing !== undefined) {
      clearTimeout(existing)
      timers.current.delete(id)
    }
  }
  const markRefused = (id: KernelId, value: boolean) => setRefused(previous => { if (previous.has(id) === value) return previous; const next = new Set(previous); if (value) next.add(id); else next.delete(id); return next })
  const mark = (id: KernelId, since: number | null) => {
    if (since === null) clearTimer(id)
    setWaiting(previous => { const next = new Map(previous); if (since !== null) next.set(id, since); else next.delete(id); return next })
  }
  const scheduleFallbackClear = (id: KernelId) => {
    clearTimer(id)
    if (unmounted.current) return
    const timer = setTimeout(() => {
      if (timers.current.get(id) === timer) {
        timers.current.delete(id)
        mark(id, null)
      }
    }, restartWaitMs)
    timers.current.set(id, timer)
  }
  useEffect(() => () => {
    unmounted.current = true
    for (const timer of timers.current.values()) clearTimeout(timer)
    timers.current.clear()
  }, [])
  const action = useKeyedAction("kernel.restart", (id: KernelId) => id, async (id: KernelId) => {
    if (!restart) return
    clearTimer(id)
    mark(id, Date.now())
    markRefused(id, false)
    left.current.delete(id)
    try { await restart(id) } catch (error) {
      // A kernel that cannot prepare its hot reload refuses and keeps running: the row says nothing restarted, and the reason goes to the log.
      if (refusedByKernel(error)) mark(id, null), markRefused(id, true)
      // A lost reply or a timeout leaves open whether the kernel took it: the row says nothing either way and follows the kernel's own state.
      else scheduleFallbackClear(id)
      throw error
    }
    scheduleFallbackClear(id)
  })
  useEffect(() => {
    if (waiting.size === 0) return
    const now = Date.now()
    let earliest = Infinity
    for (const [id, since] of waiting) {
      if (left.current.has(id)) continue
      const deadline = since + settleMs
      if (deadline > now && deadline < earliest) earliest = deadline
    }
    if (!Number.isFinite(earliest)) return
    const timer = setTimeout(() => setTick(count => count + 1), Math.max(1, earliest - now))
    return () => clearTimeout(timer)
  }, [waiting, settleMs, tick])
  useEffect(() => {
    for (const [id, since] of waiting) {
      const state = kernels.find(kernel => kernel.id === id)?.connectivity.state
      if (state !== undefined && state !== "connected") left.current.add(id)
      else if (state === "connected" && (left.current.has(id) || Date.now() - since >= settleMs)) { left.current.delete(id); mark(id, null) }
    }
  }, [kernels, waiting, tick, settleMs])
  const restarting = useMemo<ReadonlySet<KernelId>>(() => new Set(waiting.keys()), [waiting])
  return { restarting, refused, restart: action.run }
}
