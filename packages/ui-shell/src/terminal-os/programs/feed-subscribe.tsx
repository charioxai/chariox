// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useRef, useState } from "react"
import { defaultAssistantOf, subscribeToUpdates, type FeedRecipient, type Navigator, type OutlineKernel, type PersonAssistantRow } from "@chariox/terminal-domain"
import { ActionButton } from "../../design-system/ActionButton.js"
import { ChoiceRow } from "../choice-row.js"
import { Overlay } from "../overlay.js"

export interface FeedContext {
  readonly assistants?: readonly PersonAssistantRow[] | undefined
  readonly frontRoom?: { kernel: string; id: string } | undefined
}

const key = (item: FeedRecipient) => JSON.stringify([item.kernel, item.room, item.kind, item.id])
const kinds = { assistant: "Assistant", agent: "Agent", workflow: "Workflow" }

function recipients(kernels: readonly OutlineKernel[], assistants: readonly PersonAssistantRow[]) {
  const choices: FeedRecipient[] = []
  const preferred = defaultAssistantOf(assistants)
  for (const row of assistants) {
    if (!row.agent_id || !row.session_id || !kernels.some(k => k.id === row.kernel_id && !k.shared)) continue
    const target: FeedRecipient = { kernel: row.kernel_id, room: row.session_id, kind: "assistant", id: row.agent_id, name: row.name }
    if (row === preferred) choices.unshift(target)
    else choices.push(target)
  }
  for (const machine of kernels) {
    if (machine.shared) continue
    for (const project of machine.projects) for (const { room, agents, workflows } of project.rooms) {
      for (const agent of room.agents) {
        if (agents.some(item => item.id === agent.id && item.hidden)) continue
        choices.push({ kernel: machine.id, room: room.id, kind: "agent", id: agent.id, name: agent.name })
      }
      for (const workflow of workflows) {
        if (workflow.endpointCount === 0) continue
        choices.push({ kernel: machine.id, room: room.id, kind: "workflow", id: workflow.id, name: workflow.name })
      }
    }
  }
  return choices
}

export function FeedSubscribe({ navigator, kernels, machine, assistants = [], frontRoom, close, saved }: FeedContext & {
  navigator: Navigator
  kernels: readonly OutlineKernel[]
  machine: OutlineKernel
  close: () => void
  saved: () => void
}) {
  const projects = machine.projects.flatMap(project => project.id ? [{ value: project.id, label: project.name }] : [])
  const foreground = frontRoom && machine.id === frontRoom.kernel ? machine.projects.find(p => p.rooms.some(r => r.room.id === frontRoom.id)) : null
  const targets = recipients(kernels, assistants)
  // A refresh while the dialog is open must never redirect a choice to another recipient.
  const [project, selectProject] = useState(() => foreground?.id ?? projects[0]?.value ?? "")
  const [target, selectTarget] = useState(() => targets[0]?.kind === "assistant" ? key(targets[0]) : "")
  const recipient = targets.find(item => key(item) === target)
  const [level, selectLevel] = useState("all")
  const [busy, setBusy] = useState(false)
  const sending = useRef(false)
  const [error, setError] = useState("")
  const receiver = kernels.find(item => item.id === recipient?.kernel)
  const connected = receiver?.connectivity.state === "connected" && machine.connectivity.state === "connected"
  const valid = recipient && projects.some(p => p.value === project)
  async function save() {
    if (sending.current || !recipient || !valid || !connected || receiver?.connectivity.state !== "connected") return
    sending.current = true
    setBusy(true)
    setError("")
    try {
      await subscribeToUpdates(navigator.requestKernel, machine.id, project, recipient, level === "security", receiver.connectivity.protocol)
      saved()
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : "Couldn’t subscribe. Check the connection and try again.")
      sending.current = false
      setBusy(false)
    }
  }
  const hint = !projects.length ? "Open a project to follow its libraries." : !targets.length ? "Add an assistant, agent or workflow first."
    : recipient && !connected ? "Connect the project and recipient machines to save this subscription."
    : "Your list of libraries stays on the project machine."
  return <Overlay label="Software updates" className="app-popup work-editor-popup short-sheet" layer="app-popup-layer" onClose={() => { if (!sending.current) close() }}>
    <div className="app-popup-body feed-subscribe" data-feed-subscribe="">
      <strong>Software updates</strong>
      <div className="inner-list">
        <ChoiceRow label="Project" placeholder="No projects yet" value={project} options={projects} disabled={busy || !projects.length} change={selectProject} />
        <ChoiceRow label="Send to" placeholder="Choose a recipient" value={target} disabled={busy || !targets.length} change={selectTarget}
          options={targets.map(item => {
            const same = targets.some(other => other !== item && other.kind === item.kind && other.name === item.name)
            const home = kernels.find(k => k.id === item.kernel)
            const room = home?.projects.flatMap(p => p.rooms).find(r => r.room.id === item.room)?.room.title
            const label = [item.name, kinds[item.kind], ...(same ? [room, home?.name] : [])].filter(Boolean).join(" · ")
            return { value: key(item), label }
          })} />
        <ChoiceRow label="Updates" value={level} disabled={busy} change={selectLevel}
          options={[{ value: "all", label: "Everything" }, { value: "security", label: "Security only" }]} />
      </div>
      <small role="status">{error || hint}</small>
      <div className="feed-actions">
        <ActionButton kind="secondary" data-feed-cancel="" disabled={busy} onClick={close}>Cancel</ActionButton>
        <ActionButton kind="inverted" disabled={busy || !valid || !connected} onClick={() => void save()}>Subscribe</ActionButton>
      </div>
    </div>
  </Overlay>
}
