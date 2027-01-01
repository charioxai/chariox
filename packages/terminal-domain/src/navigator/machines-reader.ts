// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Reads the machine list from one kernel and follows its changes. A read that fails is read again on a growing pause, for as long
// as the link is up, until the kernel answers: a page that cannot tell which machines are offline must not guess.
import { announcesMissedEvents, refusedByKernel, withheldByDeviceLock, type KernelEventRecord, type KernelLink } from "../platform/kernel-link.js"
import { variantPayload } from "../platform/kernel-response.js"
import { boundedSend } from "./bounded-send.js"
import { listMachinesRequest, readMachines, type MachinesPayload } from "./machines-store.js"

export interface MachinesReaderDeps {
  readonly link: KernelLink
  readonly schedule: (run: () => void, delayMs: number) => () => void
  /** Pauses between reads that failed; the last repeats. */
  readonly retryDelaysMs: readonly number[]
  /** False once the link is no longer the kernel's current one. */
  readonly live: () => boolean
  readonly apply: (machines: MachinesPayload) => void
  /** The kernel will not tell this viewer its machines (a collaborator is not its owner): asking again would be refused again. */
  readonly refused: () => void
}

export interface MachinesReader {
  /** Reads the list now; a read already on its way is not repeated. */
  read(): void
  /** Reads the list now; if a read is already in flight, discards its answer and reads again once it settles. */
  refresh(): Promise<void>
  hear(event: KernelEventRecord): void
  stop(): void
}


export function startMachinesReader(deps: MachinesReaderDeps): MachinesReader {
  const send = boundedSend(deps.link, deps.schedule)
  let reading = false
  let inFlight: Promise<void> | null = null
  let failures = 0
  let cancelRetry: (() => void) | null = null
  /** Counts the changes the kernel announced; a read that began before the latest of them is older than it and is dropped. */
  let announced = 0
  /** The stream was interrupted while a read was on its way: that read may predate the gap, so its answer is dropped and the list is read again. */
  let outdated = false
  const read = () => {
    if (reading || !deps.live() || deps.link.status().state !== "ready") return
    cancelRetry?.(); cancelRetry = null
    reading = true
    const askedAt = announced
    const current = send<Record<string, unknown>>(listMachinesRequest()).then(answer => {
      reading = false
      if (inFlight === current) inFlight = null
      if (!deps.live()) return
      if (outdated) { outdated = false; read(); return }
      const machines = readMachines(variantPayload(answer, "RemoteMachinesListed"))
      if (!machines) throw new Error("The machine list came back in an unknown shape.")
      failures = 0
      if (announced === askedAt) deps.apply(machines)
    }).catch((error: unknown) => {
      reading = false
      if (inFlight === current) inFlight = null
      if (!deps.live()) return
      if (outdated) { outdated = false; read(); return }
      // The link announces the unlock of the device's screen, and the list is read again then.
      if (withheldByDeviceLock(error)) return
      if (refusedByKernel(error)) { deps.refused(); return }
      const pause = deps.retryDelaysMs[Math.min(failures++, deps.retryDelaysMs.length - 1)] ?? 10_000
      cancelRetry = deps.schedule(() => { cancelRetry = null; read() }, pause)
    })
    inFlight = current
  }
  const refresh = (): Promise<void> => {
    if (!deps.live() || deps.link.status().state !== "ready") return Promise.resolve()
    if (reading) {
      outdated = true
      const pending = inFlight ?? Promise.resolve()
      return pending.then(() => inFlight ?? undefined)
    }
    read()
    return inFlight ?? Promise.resolve()
  }
  return {
    read,
    refresh,
    hear(event) {
      if (event.event === "remote_machines_changed") {
        const machines = readMachines(event)
        if (machines) { announced++; deps.apply(machines) } else read()
      } else if (announcesMissedEvents(event)) { if (reading) outdated = true; else read() }
    },
    stop() { cancelRetry?.(); cancelRetry = null },
  }
}
