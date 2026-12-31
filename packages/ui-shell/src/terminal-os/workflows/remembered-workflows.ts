// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { roomWorkflowsResource, type KernelId, type Navigator, type RoomWorkflowsSnapshot } from "@chariox/terminal-domain"

import type { RuntimeSessionSummary } from "@chariox/kernel-transport/runtime-types"
import type { RememberedWorkflows } from "../data/workflow-session.js"

/** The Room's workflows as the data layer remembers them for this person; none without a layer. */
export function rememberedWorkflows(navigator: Navigator, kernel: KernelId, roomId: string): RememberedWorkflows | undefined {
  const store = navigator.data
  if (!store) return undefined
  const view = store.view(roomWorkflowsResource, kernel, { roomId })
  return {
    session: view.state === "data" ? view.data as unknown as RuntimeSessionSummary : null,
    save: session => store.put(roomWorkflowsResource, kernel, { roomId }, session as unknown as RoomWorkflowsSnapshot),
  }
}
