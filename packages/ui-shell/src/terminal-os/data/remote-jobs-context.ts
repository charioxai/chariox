// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext } from "react"
import type { AgentRef, KernelId } from "@chariox/terminal-domain"

export type RemoteJobPlacement = { readonly rowId: string; readonly kernelId: KernelId; readonly roomId: string; readonly execId: string; readonly destination: string }

export interface RemoteJobsHost {
  start(agent: AgentRef, processId: string): Promise<void>
  place(placement: Omit<RemoteJobPlacement, "rowId">): Promise<void>
}

export const RemoteJobsContext = createContext<RemoteJobsHost | null>(null)
