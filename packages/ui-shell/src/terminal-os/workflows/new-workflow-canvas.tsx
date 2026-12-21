// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A workflow window opened with no Room in focus: the empty canvas, with its Room chosen on it the way New Room chooses its
// machine. Nothing is guessed: the workflow is created only in the Room the person picks.
import { useState } from "react"
import type { KernelId, OutlineKernel } from "@chariox/terminal-domain"

import { Icon } from "../icon.js"
import { OptionChooser } from "../option-chooser.js"
import type { WorkflowRoom } from "./new-workflow.js"

const newRoomChoice = "new-room"
const roomValue = (room: WorkflowRoom) => `${room.kernelId}/${room.id}`

/** Every Room on the person's machines, in the machines' order. Picking one whose machine is away says so (newWorkflow). */
export function workflowRoomChoices(kernels: readonly OutlineKernel[]) {
  return kernels.flatMap(kernel => kernel.projects.flatMap(project => project.rooms).map(entry => ({
    room: { kernelId: kernel.id as KernelId, id: entry.room.id },
    value: roomValue({ kernelId: kernel.id as KernelId, id: entry.room.id }),
    label: `${entry.room.title} · ${kernel.name}`,
  })))
}

export function NewWorkflowCanvas({ kernels, create, newRoom }: {
  readonly kernels: readonly OutlineKernel[]
  /** Creates the workflow in the chosen Room; this window then shows it. */
  readonly create: (room: WorkflowRoom) => Promise<void>
  /** Opens New Room; the Room it makes is then offered here. */
  readonly newRoom: () => void
}) {
  const [menu, setMenu] = useState<HTMLElement | null>(null)
  const [creating, setCreating] = useState(false)
  const rooms = workflowRoomChoices(kernels)
  const choose = (value: string) => {
    setMenu(null)
    if (value === newRoomChoice) { newRoom(); return }
    const chosen = rooms.find(choice => choice.value === value)
    if (!chosen) return
    setCreating(true)
    void create(chosen.room).finally(() => setCreating(false))
  }
  return <section className="workspace-surface workspace-workflow new-workflow-surface" aria-label="Empty workflow canvas" data-new-workflow-canvas>
    <button type="button" className="prompt-setting prompt-setting-machine" data-new-workflow-room aria-label="Room: choose where this workflow lives" aria-haspopup="menu" aria-expanded={menu !== null} aria-busy={creating || undefined} disabled={creating} onClick={event => setMenu(menu ? null : event.currentTarget)}>
      <Icon name="room" /><span>Room</span>
    </button>
    {menu ? <OptionChooser anchor={menu} label="Choose Room" choices={[...rooms, { value: newRoomChoice, label: "New Room…" }]} selected="" onClose={() => setMenu(null)} onChoose={choose} /> : null}
  </section>
}
