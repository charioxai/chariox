// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The steps the kernel runs to set a new Room up (a worktree, a repository, a publication), shown at the top of the Room's first agent's pane
// in every client. They leave when the kernel clears them; a failure says what to do and offers the way on.
import { PaneButton } from "../design-system/PaneButton.js"
import { memo } from "react"
import type { RoomSetupStep } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"

const words: Readonly<Record<RoomSetupStep["id"], { readonly working: string; readonly done: string }>> = {
  git_init: { working: "Initializing Git…", done: "Git initialized" },
  worktree: { working: "Creating worktree…", done: "Worktree created" },
  publish: { working: "Publishing…", done: "Published" },
}
/** What a failed step offers: a publication is tried again; the others let the Room work without them. */
const way: Readonly<Record<RoomSetupStep["id"], { readonly action: "retry" | "dismiss"; readonly label: string }>> = {
  git_init: { action: "dismiss", label: "Continue without Git" },
  worktree: { action: "dismiss", label: "Use current checkout" },
  publish: { action: "retry", label: "Retry" },
}

const capitalized = (message: string) => message.charAt(0).toUpperCase() + message.slice(1)

export const RoomSetupRows = memo(function RoomSetupRows({ steps, retry, dismiss }: { readonly steps: readonly RoomSetupStep[]; readonly retry: () => void; readonly dismiss: () => void }) {
  if (steps.length === 0) return null
  return <div data-room-setup>
    {steps.map(step => step.state === "failed"
      ? <div key={step.id} className="ap-error-final" role="alert" data-setup-step={step.id} data-state="failed">
        <p>{capitalized(step.message ?? "This step did not finish.")}</p>
        <div className="ap-actions"><ActionControl action="room.setup_step"><PaneButton data-setup-action={way[step.id].action} onClick={way[step.id].action === "retry" ? retry : dismiss}>{way[step.id].label}</PaneButton></ActionControl></div>
      </div>
      : <p key={step.id} className="pane-transcript-progress" role="status" data-setup-step={step.id} data-state={step.state}>{step.state === "done" ? words[step.id].done : words[step.id].working}</p>)}
  </div>
})
