// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import type { RuntimeWorkflowPublicationSummary } from "@chariox/kernel-transport/runtime-types"
import { useHeadStyle } from "../head-style.js"
import { Icon } from "../icon.js"
import type { AppPickedAgent, AppPickedWorkflow, AppRecipient } from "../programs/app-view-chrome-bridge.js"
import { DelayedLoadingMark } from "../programs/files/delayed-loading-mark.js"
import { useStore } from "../use-store.js"

const styles = `
.terminal-os [data-recipients] { display: flex; flex-direction: column; min-height: 0; color: var(--ink); }
.terminal-os [data-recipients] header { display: flex; justify-content: space-between; align-items: center; padding: var(--density-gap) var(--density-pad-inline); border-bottom: var(--rule); }
.terminal-os [data-recipients] .agents-search { flex: none; margin: var(--density-gap) var(--density-pad-inline) 0; }
.terminal-os [data-recipients] .recipient-list {
  overflow: auto; padding: 0 var(--density-gap) var(--density-gap); margin-bottom: var(--density-gap);
  background:
    linear-gradient(transparent, var(--panel) 70%) bottom / 100% calc(var(--density-gap) * 3) no-repeat local,
    linear-gradient(transparent, color-mix(in srgb, var(--ink) 18%, transparent)) bottom / 100% var(--density-gap) no-repeat scroll;
}
.terminal-os [data-recipients] section + section { border-top: var(--rule); margin-top: var(--density-gap); }
.terminal-os [data-recipients] :is(h3, p) { font-size: inherit; margin: var(--density-gap) var(--density-pad-block); color: var(--muted); }
.terminal-os [data-recipient] { display: flex; width: 100%; gap: var(--density-gap); align-items: baseline; justify-content: space-between; text-align: left; min-height: var(--density-row); padding: var(--density-pad-block); font: inherit; color: inherit; background: transparent; border: 0; border-radius: var(--density-radius); cursor: var(--cursor-pointer); overflow-wrap: anywhere; }
.terminal-os [data-recipient] span + span { color: var(--muted); text-align: right; }
.terminal-os [data-recipient]:is(:focus-visible,:hover) { background: var(--surface-hover); }
`

type Load = { readonly workflows: AppPickedWorkflow[]; readonly failed: boolean }

// Look only in Rooms with workflows. The inventory and unselected targets stay in the host.
function useWorkflows(navigator: Navigator, kernelId: KernelId) {
  const phase = useStore(navigator.rooms)[kernelId]?.phase.state
  const [load, setLoad] = useState<Load | null>(null)
  const [attempt, retry] = useState(0)
  useEffect(() => {
    setLoad(null)
    // Take one snapshot per opening or retry. Unrelated Room activity must not reset a search.
    const rooms = navigator.rooms.get()[kernelId]
    if (!rooms || phase === "loading") return
    let cancelled = false
    const pending = rooms.rooms.filter(room => room.workflows.length > 0).values()
    const workflows: AppPickedWorkflow[] = []
    let failed = phase === "failed"
    async function read() {
      while (!cancelled) {
        const room = pending.next().value
        if (!room) return
        try {
          const response = await navigator.requestKernel(kernelId, { ListWorkflowPublications: { session_id: room.id } }) as {
            WorkflowPublicationsListed?: { publications: RuntimeWorkflowPublicationSummary[] }
          }
          const publications = response.WorkflowPublicationsListed?.publications
          if (!publications) { failed = true; continue }
          const live = publications.filter(p => p.enabled && p.kind === "event_based")
          for (const pub of live) {
            const workflow = room.workflows.find(w => w.id === pub.workflow_id)
            if (!workflow) continue
            const multiple = live.some(other => other !== pub && other.workflow_id === workflow.id)
            workflows.push({
              kind: "workflow", sessionId: room.id, publicationRef: pub.id,
              ...(pub.queue_ref ? { queueRef: pub.queue_ref } : {}),
              name: multiple ? `${workflow.name} · ${pub.alias || pub.endpoint_id || pub.id}` : workflow.name,
              roomName: room.title,
            })
          }
        } catch { failed = true }
      }
    }
    void Promise.all(Array.from({ length: 4 }, read)).then(() => {
      if (!cancelled) setLoad({ failed, workflows: workflows.sort((a, b) => a.name.localeCompare(b.name) || a.roomName.localeCompare(b.roomName)) })
    })
    return () => { cancelled = true }
  }, [phase, navigator, kernelId, attempt])
  return { load, retry: () => retry(attempt + 1) }
}

export function NotificationRecipients({ navigator, kernelId, agents, assistants, done }: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly agents: readonly AppPickedAgent[]
  readonly assistants: readonly AppPickedAgent[]
  readonly done: (recipient: AppRecipient | null) => void
}) {
  useHeadStyle("notification-recipients", styles)
  const { load, retry } = useWorkflows(navigator, kernelId)
  const [query, search] = useState("")
  const groups = [["Agents", agents], ["Assistants", assistants], ["Workflows", load?.workflows ?? []]] as const
  const many = agents.length + assistants.length + (load?.workflows.length ?? 0) >= 10
  const visible = (item: AppRecipient) => !many || `${item.name} ${item.roomName}`.toLowerCase().includes(query.trim().toLowerCase())
  return <div data-recipients="">
    <header><strong>Choose a recipient</strong><button className="agents-tool" type="button" aria-label="Close" onClick={() => done(null)}><Icon name="close" /></button></header>
    {many && <label className="agents-search"><Icon name="search" /><input value={query} aria-label="Search recipients" placeholder="Search by name or Room" onChange={event => search(event.currentTarget.value)}
      onKeyDown={event => { if (event.key === "Escape" && query) { event.preventDefault(); search("") } }} /></label>}
    <div className="recipient-list">
      {groups.map(([label, items]) => {
        const shown = items.filter(visible)
        if (!shown.length) return null
        return <section key={label}><h3>{label}</h3>
          {shown.map(item => <button key={item.kind === "workflow" ? `${item.sessionId}:${item.publicationRef}` : item.id} data-recipient={item.kind}
            type="button" onClick={() => done(item)}><span>{item.name}</span>{item.roomName && <span>{item.roomName}</span>}</button>)}
        </section>
      })}
      {!load && <DelayedLoadingMark />}
      {load?.failed && <p role="alert">Some workflows couldn’t be loaded. <button type="button" onClick={retry}>Try again</button></p>}
      {load && !groups.some(([, items]) => items.some(visible)) && <p>{query ? "No matching recipients" : "No recipients available"}</p>}
    </div>
  </div>
}
