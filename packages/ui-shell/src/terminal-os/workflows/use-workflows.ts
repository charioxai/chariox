// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { deferredWorkflowSession } from "../data/deferred-workflow-session.js"
import type { WorkflowSession } from "../data/workflow-session.js"

export function useWorkflows(navigator: Navigator, kernelId: KernelId, roomId: string, prepared?: WorkflowSession, live = true): WorkflowSession | null {
  const [owned, setOwned] = useState<{ readonly navigator: Navigator; readonly kernelId: KernelId; readonly roomId: string; readonly session: WorkflowSession } | null>(null)
  useEffect(() => {
    if (prepared || !live) return
    const started = deferredWorkflowSession(navigator, kernelId, roomId)
    void started.refresh().catch(() => {})
    setOwned({ navigator, kernelId, roomId, session: started })
    return () => { void started.close() }
  }, [navigator, kernelId, roomId, prepared, live])
  return prepared ?? (owned?.navigator === navigator && owned.kernelId === kernelId && owned.roomId === roomId ? owned.session : null)
}
