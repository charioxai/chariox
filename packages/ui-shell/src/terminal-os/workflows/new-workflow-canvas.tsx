// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A workflow window opened with no Room in focus: the empty canvas, with its Room chosen on it the way New Room chooses its
// machine. Nothing is guessed: the workflow is created only in the Room the person picks.
import { SettingButton } from "../../design-system/SettingButton.js"
import { useEffect, useRef, useState, memo } from "react"
import type { KernelId, OutlineKernel } from "@chariox/terminal-domain"

import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"
import { OptionChooser } from "../option-chooser.js"
import type { WorkflowRoom } from "./new-workflow.js"
import type { WorkflowCommandEnvelope } from "./workflow-commands.js"
import "../press-styles.js"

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

export const NewWorkflowCanvas = memo(function NewWorkflowCanvas({ kernels, create, newRoom }: {
  readonly kernels: readonly OutlineKernel[]
  /** Creates the workflow in the chosen Room; this window then shows it. */
  readonly create: (room: WorkflowRoom) => Promise<void>
  /** Opens New Room; the Room it makes is then offered here. */
  readonly newRoom: () => void
}) {
  const canvasRef = useRef<HTMLElement>(null)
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
  useEffect(() => {
    const host = canvasRef.current
    if (!host) return
    const onCommand = (event: Event) => {
      const envelope = (event as CustomEvent<WorkflowCommandEnvelope>).detail
      if (envelope.command.kind !== "chooseRoom") return
      envelope.handled = true
      if (envelope.command.newRoom) {
        setMenu(null)
        newRoom()
        envelope.detail = { new_room: true }
        return
      }
      const { kernelId, roomId } = envelope.command
      const chosen = rooms.find(choice => choice.room.id === roomId && (!kernelId || choice.room.kernelId === kernelId))
      if (!chosen) {
        envelope.code = "room_not_found"
        envelope.message = `Room "${roomId ?? ""}" is not offered on this New Workflow canvas.`
        return
      }
      setMenu(null)
      setCreating(true)
      envelope.pending = create(chosen.room).then(
        () => { envelope.detail = { room: chosen.room.id, kernel: chosen.room.kernelId } },
        error => { envelope.code = "workflow_create_failed"; envelope.message = error instanceof Error ? error.message : String(error) },
      ).finally(() => setCreating(false))
    }
    host.addEventListener("workflow-command", onCommand)
    return () => host.removeEventListener("workflow-command", onCommand)
  })
  return <section ref={canvasRef} className="workspace-surface workspace-workflow new-workflow-surface" aria-label="Empty workflow canvas" data-new-workflow-canvas>
    <p className="new-workflow-empty" data-new-workflow-empty>Choose a Room to start a workflow.</p>
    <ActionControl action="workflow.choose_room"><SettingButton className="prompt-setting-machine" data-new-workflow-room aria-label="Room: choose where this workflow lives" aria-haspopup="menu" aria-expanded={menu !== null} aria-busy={creating || undefined} disabled={creating} onClick={event => setMenu(menu ? null : event.currentTarget)}>
      <Icon name="room" /><span>Choose Room</span>
    </SettingButton></ActionControl>
    {menu ? <OptionChooser anchor={menu} label="Choose Room" choices={[...rooms, { value: newRoomChoice, label: "New Room…" }]} selected="" onClose={() => setMenu(null)} onChoose={choose} /> : null}
  </section>
})
