// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useContext } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { RemoteJobsContext, type RemoteJobPlacement } from "./remote-jobs-context.js"
import { useAction, useKeyedAction } from "./use-action.js"

export function useMoveSessionJob(navigator: Navigator) {
  return useAction("remote-jobs.move", async (source: KernelId, sessionId: string, processId: string, kernel: KernelId) => {
    const reply = await navigator.requestKernel(source, { RunSessionProcessRemotely: { session_id: sessionId, process_id: processId, kernel } })
    if (!reply || typeof reply !== "object" || !reply.SessionProcessRemoteStarted) throw Error("The machine did not confirm the job move.")
  })
}

export function usePlaceTerminalLaunch() {
  const host = useContext(RemoteJobsContext)
  const action = useKeyedAction("machines.place-launch", (placement: RemoteJobPlacement) => placement.rowId, async (placement) => {
    if (!host) throw Error("Remote placement is unavailable.")
    await host.place(placement)
  })
  return { ...action, available: host !== null }
}
