// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The shell's openers: plain functions that open a Project, a Room (at an agent), a workflow or an app, and star a Project or
// a Room. The dock, the Desktop and the agents panel call them, so a click, a shortcut and an agent open things the same way.
import type { OutlineKernel, OutlineProject, OutlineRoom } from "@chariox/terminal-domain"

import type { DockAppId } from "./dock-apps.js"
import type { RevealHit } from "./prepared-rooms.js"

export type ShellOpeners = {
  readonly openProject: (kernel: OutlineKernel, project: OutlineProject) => void
  /** A Project with an id has an Environment; the Default Project has none. */
  readonly openEnvironment: (kernel: OutlineKernel, project: { readonly id: string; readonly name: string }) => void
  /** A Room that already has a window on the Desk is brought forward; `at` shows a line of the agent's conversation, as a search hit does. */
  readonly openRoom: (kernel: OutlineKernel, room: OutlineRoom, agentId?: string, at?: RevealHit) => void
  /** Pre-warms a Room session on hover or pointerdown so opening it hits an already-attaching session. */
  readonly warmRoom?: (kernel: OutlineKernel, room: OutlineRoom, agentId?: string) => void
  readonly openWorkflow: (kernel: OutlineKernel, room: OutlineRoom, id: string, title: string) => void
  /** An app opens its window or brings it forward; Rooms and Workflows show their open windows (`openDockApp`). */
  readonly openApp: (app: DockAppId) => void
  /** The star on a Project pins it in the kernel; the star on a Room is persisted by the kernel. */
  readonly toggleProjectPin: (kernel: OutlineKernel, project: OutlineProject) => void
  readonly toggleRoomFavorite: (kernel: OutlineKernel, room: OutlineRoom) => void
}
