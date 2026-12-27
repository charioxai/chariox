// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react"
import { createKernelClock, kernelTimeFromHealth, machineRoomResources, retryDelayAfter, withRetryJitter, type KernelClock, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { expectRoomTerminalResult, listRoomTerminalsRequest } from "@chariox/kernel-client/room-terminal"
import { expectRunCommandResult, runCommandMinimumProtocolVersion, runCommandRequest } from "@chariox/kernel-client/run-command"
import { readProcesses, supportsHealthProcesses } from "../health/process-feed.js"
import { readDiskUsage, type RoomDiskUsage } from "./disk-usage.js"
import { pollWhileVisible } from "../visible-poll.js"
import { useScreenBlanked } from "../screen-lock-context.js"
import { execsAfter, processChanges, samplesAfter } from "../data/process-changes.js"
import { roomKey, type RoomSamples, type RoomExecs } from "./process-tree.js"

const execListMs = 5_000
const maxClockRetryMs = 30_000
const noopSubscribe = () => () => {}

interface Seen { samples: RoomSamples; disk: RoomDiskUsage; execs: RoomExecs; titles: Readonly<Record<string, string>>; /** The machines' clocks: without one no row of the list has an age, a CPU share or a memory use. */ readonly clocks: Map<string, KernelClock> }
/** What each machine reported last: a window opened again starts from it, and the next report corrects it. */
const seenBy = new WeakMap<Navigator, Seen>()
const seenOf = (navigator: Navigator): Seen => {
  let seen = seenBy.get(navigator)
  if (!seen) seenBy.set(navigator, seen = { samples: {}, disk: {}, execs: {}, titles: {}, clocks: new Map() })
  return seen
}

export function useProcessSamples(navigator: Navigator, outline: readonly OutlineKernel[], active = true) {
  const screenBlanked = useScreenBlanked()
  const live = active && !screenBlanked
  const kernels = useSyncExternalStore(live ? navigator.kernels.subscribe : noopSubscribe, navigator.kernels.get)
  const seen = seenOf(navigator)
  const [execs, setExecs] = useState(seen.execs)
  const [samples, setSamples] = useState(seen.samples), [, tick] = useState(0)
  const [disk, setDisk] = useState(seen.disk)
  const [titles, setTitles] = useState(seen.titles), asked = useRef(new Set<string>())
  useEffect(() => { Object.assign(seen, { samples, disk, execs, titles }) }, [seen, samples, disk, execs, titles])
  const changes = useSyncExternalStore(processChanges(navigator).subscribe, processChanges(navigator).get)
  const shown = useMemo(() => ({ samples: samplesAfter(samples, changes), execs: execsAfter(execs, changes) }), [samples, execs, changes])
  const feeds = useRef(new Map<string, () => void>())
  const connected = outline.filter(kernel => kernel.connectivity.state === "connected")
  const supported = connected.filter(kernel => supportsHealthProcesses(kernels.byId[kernel.id]?.link))
  // A kept clock stands still while the device sleeps: it is set anew once at every opening, and shows its old time until then.
  const clocks = useRef(seen.clocks), setAnew = useRef(new Set<string>())
  const clockRetry = useRef(new Map<string, { readonly failures: number; readonly nextAt: number }>())
  const clockInFlight = useRef(new Map<string, KernelClock>())
  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])
  const syncClock = (id: string, clock: KernelClock) => {
    if (clockInFlight.current.get(id) === clock) return
    clockInFlight.current.set(id, clock)
    void clock.synchronize().then(
      () => {
        if (clockInFlight.current.get(id) !== clock) return
        clockInFlight.current.delete(id)
        clockRetry.current.delete(id)
        if (mounted.current) tick(before => before + 1)
      },
      error => {
        if (clockInFlight.current.get(id) !== clock) return
        clockInFlight.current.delete(id)
        const failures = (clockRetry.current.get(id)?.failures ?? 0) + 1
        const pause = withRetryJitter(Math.min(retryDelayAfter(failures), maxClockRetryMs))
        clockRetry.current.set(id, { failures, nextAt: Date.now() + pause })
        console.warn("Health clock synchronization failed", error instanceof Error ? error.name : "Error")
        if (mounted.current) tick(before => before + 1)
      },
    )
  }
  const roomIds = supported.flatMap(kernel => kernel.projects.flatMap(project => project.rooms.map(entry => [kernel.id, entry.room.id] as const)))
  const commandRooms = roomIds.filter(([id]) => {
    const link = kernels.byId[id]?.link
    return link?.state === "ready" && link.protocol !== null && link.protocol >= runCommandMinimumProtocolVersion
  })
  const commandSignature = JSON.stringify(commandRooms)
  const signature = JSON.stringify([supported.map(kernel => kernel.id), roomIds])
  useEffect(() => {
    if (!live) {
      for (const close of feeds.current.values()) close()
      feeds.current.clear(); setAnew.current.clear(); clockRetry.current.clear()
      return
    }
    const kernelIds = new Set<string>(supported.map(kernel => kernel.id))
    for (const [id, clock] of clocks.current) if (!kernelIds.has(id)) { clock.invalidate(); clocks.current.delete(id); setAnew.current.delete(id); clockRetry.current.delete(id); clockInFlight.current.delete(id) }
    for (const kernel of supported) if (!setAnew.current.has(kernel.id)) {
      const clock = clocks.current.get(kernel.id) ?? createKernelClock(async () => kernelTimeFromHealth(await navigator.requestKernel(kernel.id, {GetDaemonHealth: null})))
      clocks.current.set(kernel.id, clock); setAnew.current.add(kernel.id)
      syncClock(kernel.id, clock)
    }
    const wanted = new Set(roomIds.map(([kernel, room]) => roomKey(kernel, room)))
    for (const [key, close] of feeds.current) if (!wanted.has(key)) { feeds.current.delete(key); close() }
    for (const [kernel, room] of roomIds) {
      const key = roomKey(kernel, room); if (feeds.current.has(key)) continue
      const close = navigator.watchKernelResource(kernel, machineRoomResources, { roomId: room }, { session_id: room }, resource => {
        const processes = readProcesses(resource.processes), disk = readDiskUsage(resource.disk_usage)
        if (processes) setSamples(before => ({ ...before, [key]: processes }))
        if (disk) setDisk(before => ({ ...before, [key]: disk }))
      })
      feeds.current.set(key, close)
    }
  }, [navigator, signature, live])
  const wasInactive = useRef(false)
  useEffect(() => {
    if (!live || commandRooms.length === 0) return
    let closed = false
    // The kernel announces no change of its commands, so the list is read while the window and tab are shown and never while hidden.
    const refresh = async () => {
      const updates: Record<string, RoomExecs[string]> = {}
      const reads = commandRooms.map(([kernel, room]) => {
        const key = roomKey(kernel, room)
        return navigator.requestKernel(kernel, runCommandRequest({kind: "room_workspace", session_id: room}, {operation: "exec_list"}))
          .then(response => { updates[key] = expectRunCommandResult(response, "exec_listed").execs })
          .catch(error => { console.warn("Machines command inventory will retry", error instanceof Error ? error.name : "Error"); throw error })
      })
      const outcomes = await Promise.allSettled(reads)
      if (!closed && Object.keys(updates).length > 0) setExecs(before => ({...before, ...updates}))
      if (outcomes.some(outcome => outcome.status === "rejected")) throw new Error("A command inventory read failed")
    }
    const stop = pollWhileVisible(refresh, {intervalMs: execListMs})
    return () => { closed = true; stop() }
  }, [navigator, commandSignature, live])
  // A terminal is named as the Terminal view names it; the kernel's list answers once per set of unnamed terminals.
  useEffect(() => {
    if (!live) return
    for (const [kernel, room] of roomIds) {
      const unnamed = (samples[roomKey(kernel, room)] ?? []).filter(row => row.owner.kind === "terminal" && !titles[roomKey(kernel, row.owner.id)]).map(row => row.owner.id)
      const ask = JSON.stringify([kernel, room, unnamed]); if (unnamed.length === 0 || asked.current.has(ask)) continue
      asked.current.add(ask)
      void navigator.requestKernel(kernel, listRoomTerminalsRequest({sessionId: room}))
        .then(response => { const named = Object.fromEntries(expectRoomTerminalResult(response, "listed").terminals.map(terminal => [roomKey(kernel, terminal.terminal_id), terminal.title])); setTitles(before => ({...before, ...named})) })
        .catch(error => { asked.current.delete(ask); console.warn("Health terminal names unavailable", error instanceof Error ? error.name : "Error") })
    }
  }, [navigator, signature, samples, titles, live])
  const hasUnsyncedClock = supported.some(kernel => (clocks.current.get(kernel.id)?.now() ?? null) === null)
  const hasTimedRows =
    Object.values(shown.samples).some(rows => rows.length > 0) ||
    Object.values(disk).some(entries => entries.length > 0) ||
    Object.values(shown.execs).some(entries => entries.some(entry => entry.state.kind === "queued"))
  const needsTick = live && (hasUnsyncedClock || hasTimedRows)
  useEffect(() => {
    if (!live) {
      wasInactive.current = true
      return
    }
    if (!needsTick) {
      wasInactive.current = false
      return
    }
    let timer: ReturnType<typeof setInterval> | undefined
    const step = () => {
      const nowMs = Date.now()
      for (const [id, clock] of clocks.current) {
        if (clock.now() !== null) continue
        const retry = clockRetry.current.get(id)
        if (retry && nowMs < retry.nextAt) continue
        syncClock(id, clock)
      }
      if (hasTimedRows) tick(before => before + 1)
    }
    const start = () => {
      if (timer || (typeof document !== "undefined" && document.hidden)) return
      timer = setInterval(step, 1000)
    }
    const stop = () => {
      if (!timer) return
      clearInterval(timer)
      timer = undefined
    }
    const onVisibility = () => {
      if (typeof document !== "undefined" && document.hidden) stop()
      else { step(); start() }
    }
    if (typeof document !== "undefined") document.addEventListener("visibilitychange", onVisibility)
    if (wasInactive.current) {
      wasInactive.current = false
      if (typeof document === "undefined" || !document.hidden) step()
    }
    start()
    return () => {
      if (typeof document !== "undefined") document.removeEventListener("visibilitychange", onVisibility)
      stop()
    }
  }, [live, needsTick, hasTimedRows])
  useEffect(() => () => { for (const close of feeds.current.values()) close(); feeds.current.clear() }, [navigator])
  return { kernels, samples: shown.samples, disk, execs: shown.execs, titles, times: new Map([...clocks.current].map(([id, clock]) => [id, clock.now()])) }
}
