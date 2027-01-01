// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Notification center's Subscriptions tab (OSS docs/NOTIFICATION_CENTER_PLAN.md section 6): one row per subscription of the person's
// machines, and the inspector that says why it exists, what it picked and what each recent event did.
import { useEffect, useMemo, useRef, useState, memo } from "react"
import { type Navigator, type NotificationSubscriptionHealth, type NotificationSubscriptionMode, type NotificationSubscriptionRow, type NotificationTraceLine, type NotificationTraceTurn, type OutlineKernel } from "@chariox/terminal-domain"

import { ActionControl } from "../action-control.js"
import { DataTable, type DataTableColumn } from "../data-table.js"
import { testSubscription, useSubscriptionTrace, type SubscriptionEntry, type usePersonSubscriptions } from "../data/use-person-subscriptions.js"
import { FeedDelivery } from "./feed-delivery.js"
import { useMinuteNow } from "../minute-tick.js"
import { ServiceInspector } from "../service-inspector.js"
import { useCompact } from "../use-compact.js"
import { Icon } from "../icon.js"
import { MachineRowMenu } from "../machines/row-menu.js"
import { reportUiError } from "../ui-error.js"
import { SETTINGS_COMMAND_EVENT, type SettingsCommandEnvelope } from "../ui-actions/settings-commands.js"
import "../press-styles.js"

type Actions = Omit<ReturnType<typeof usePersonSubscriptions>, "entries" | "known">

const healthWords: Readonly<Record<NotificationSubscriptionHealth, string>> = {
  ok: "OK", paused: "Paused", loop_stopped: "Loop stopped", options_changed: "Options changed", subscriber_gone: "Subscriber is gone", source_gone: "Source is gone",
}
const outcomeWords = (line: NotificationTraceLine, who: string) => {
  switch (line.outcome) {
    case "delivered": return `Woke ${who}`
    case "filtered": return line.detail ?? "Filtered out"
    case "paused": return "Held: the subscription is paused"
    case "options_changed": return "Held: the source changed its options"
    case "loop_stopped": return "Dropped: it came back to the subscription that caused it"
  }
}
const sourceKinds: Readonly<Record<string, string>> = { workflow_exit: "Workflow", workflow_run: "Workflow", owner_action: "Workflow", app_event: "App", feed: "Feed" }
/** How long ago, as the Machines table words it: "Now", "38m", "2h", "3d". */
function when(atMs: number | null, now: number): string {
  if (atMs === null) return "Never"
  const minutes = Math.floor((now - atMs) / 60_000), hours = Math.floor(minutes / 60)
  return minutes < 1 ? "Now" : minutes < 60 ? `${minutes}m` : hours < 24 ? `${hours}h` : `${Math.floor(hours / 24)}d`
}
const sentence = (words: string) => /[.!?]$/.test(words) ? words : `${words}.`

/** What a row shows: who hears, where it lives, the source and its machine, and what it picked. */
function rowWords(entry: SubscriptionEntry, kernels: readonly OutlineKernel[]) {
  const room = entry.roomTitle ?? "Room"
  if (entry.line.kind === "person") {
    const { responsibility } = entry.line
    return { who: "You", where: "Notification center", source: responsibility.workflowName, sourceDetail: `Workflow · ${entry.kernel.name}`, filter: "Runs that need you",
      why: `Runs of ${responsibility.workflowName} that need you come to your Inbox.`, fired: responsibility.fired, lastFiredAtMs: responsibility.lastFiredAtMs, health: "ok" as const }
  }
  const { row } = entry.line
  const who = row.subscriberName ?? (row.target.kind === "outside_agent" ? "An outside agent" : "A removed subscriber")
  const where = row.responsibleFor ? `Responsible for ${row.responsibleFor} · ${room}` : row.target.kind === "workflow" ? `Workflow · ${room} · ${entry.kernel.name}` : `${room} · ${entry.kernel.name}`
  const machine = row.source ? kernels.find(kernel => kernel.id === row.source?.kernelId)?.name ?? "another machine" : null
  const why = row.prompt ? `${who} is asked: ${sentence(row.prompt)}` : row.target.kind === "workflow" ? `Each event starts a run of ${who}.` : `Each event goes to ${who}.`
  return { who, where, source: row.source?.name ?? "A removed source", sourceDetail: row.source ? `${sourceKinds[row.source.kind] ?? "Source"} · ${machine}` : "Removed",
    filter: row.source?.kind === "feed" ? (row.filter.length ? "Security only" : "Everything") : row.filter.length ? `Only ${row.filter.join(", ")}` : "Every event", why: row.once ? `${why} It ends after one delivery.` : why, fired: row.fired, lastFiredAtMs: row.lastFiredAtMs, health: row.health }
}

const modeChoices: readonly { readonly mode: NotificationSubscriptionMode; readonly label: string }[] = [{ mode: "queue", label: "Queue" }, { mode: "steer", label: "Steer" }]

const identity = (name: string, detail: string) => <div className="machines-identity"><div>{name}<small>{detail}</small></div></div>

/** Pause, test, move and remove; Change subscriber turns the menu into the other agents of the subscription's Room. A subscription that
 *  follows a workflow's responsible agent is changed on the workflow, so it has neither. */
const RowMenu = memo(function RowMenu({ entry, row, who, actions, test }: { readonly entry: SubscriptionEntry; readonly row: NotificationSubscriptionRow; readonly who: string; readonly actions: Actions; readonly test: () => void }) {
  return <MachineRowMenu label={`Actions for ${who}`}>{close => <RowChoices entry={entry} row={row} actions={actions} test={test} close={close} />}</MachineRowMenu>
})

const RowChoices = memo(function RowChoices({ entry, row, actions, test, close }: { readonly entry: SubscriptionEntry; readonly row: NotificationSubscriptionRow; readonly actions: Actions; readonly test: () => void; readonly close: () => void }) {
  const [moving, setMoving] = useState(false)
  const choice = (action: string, label: string, run: () => void) => <ActionControl key={action} action="notifications.subscription"><button type="button" role="menuitem" className="agent-option-choice" data-action={action} onClick={run}>{label}</button></ActionControl>
  if (moving) {
    const agents = entry.kernel.projects.flatMap(project => project.rooms).find(room => room.room.id === entry.roomId)?.agents ?? []
    const current = row.target.kind === "agent" ? row.target.agentId : null
    return agents.filter(agent => agent.id !== current).map(agent => choice(`to:${agent.id}`, agent.name, () => { close(); void actions.move.run(entry, row, agent.id) }))
  }
  return [
    choice("pause", row.paused ? "Resume" : "Pause", () => { close(); void actions.pause.run(entry, row) }),
    choice("test", "Test", () => { close(); test() }),
    ...(row.mode ? [choice("mode", row.mode === "steer" ? "Wait for the turn to end" : "Join the running turn", () => { close(); void actions.mode.run(entry, row, row.mode === "steer" ? "queue" : "steer") })] : []),
    ...(row.target.kind === "agent" && !row.responsibleFor ? [choice("change", "Change subscriber", () => setMoving(true))] : []),
    ...(row.responsibleFor ? [] : [choice("remove", "Remove", () => { close(); void actions.remove.run(entry, row) })]),
  ]
})

export const SubscriptionsView = memo(function SubscriptionsView({ navigator, entries, known, kernels, actions, selected, select, openTurn }: {
  readonly navigator: Navigator; readonly entries: readonly SubscriptionEntry[]; readonly known: boolean; readonly kernels: readonly OutlineKernel[]; readonly actions: Actions
  readonly selected: string | null; readonly select: (key: string | null) => void; readonly openTurn: (entry: SubscriptionEntry, turn: NotificationTraceTurn) => void
}) {
  const now = useMinuteNow(entries.length > 0)
  const root = useRef<HTMLDivElement>(null)
  // A dry run's words stay on its row until the center closes; they are what the person asked to see.
  const [tested, setTested] = useState<ReadonlyMap<string, string>>(new Map())
  const inspected = entries.find(entry => entry.key === selected) ?? null
  const inspectedRow = inspected?.line.kind === "subscription" ? inspected.line.row : null
  const trace = useSubscriptionTrace(navigator, inspected)
  const test = (entry: SubscriptionEntry, row: NotificationSubscriptionRow) => {
    select(entry.key)
    return testSubscription(navigator, entry, row).then(result => { setTested(previous => new Map(previous).set(entry.key, result)); return result }).catch(error => { reportUiError("subscriptions.test", error); throw error })
  }
  useEffect(() => {
    const host = root.current?.closest<HTMLElement>("[data-notification-center]") ?? root.current
    if (!host) return
    const listener = (event: Event) => {
      const envelope = (event as CustomEvent<SettingsCommandEnvelope>).detail
      if (envelope.command.kind !== "notificationsSubscription") return
      const cmd = envelope.command
      if (cmd.action === "close_inspector") {
        envelope.handled = true
        select(null)
        envelope.detail = { closed: true }
        return
      }
      if (cmd.action === "open_turn") {
        if (!inspected) { envelope.handled = true; envelope.code = "no_inspected_subscription"; envelope.message = "Inspect a subscription first."; return }
        const line = cmd.occurrenceId
          ? trace.find(candidate => candidate.occurrenceId === cmd.occurrenceId && candidate.outcome === "delivered" && candidate.turn)
          : trace.find(candidate => candidate.outcome === "delivered" && candidate.turn)
        if (!line?.turn) { envelope.handled = true; envelope.code = "turn_not_found"; envelope.message = "No delivered event with a turn to open."; return }
        envelope.handled = true
        openTurn(inspected, line.turn)
        envelope.detail = { occurrence_id: line.occurrenceId, opened: true }
        return
      }
      const match = cmd.subscriptionId
        ? entries.find(entry => (!cmd.kernelId || entry.kernel.id === cmd.kernelId)
          && (entry.line.kind === "subscription" ? entry.line.row.subscriptionId === cmd.subscriptionId : entry.line.responsibility.workflowId === cmd.subscriptionId))
        : inspected
      if (!match) return
      if (cmd.action === "inspect") {
        envelope.handled = true
        select(match.key)
        envelope.detail = { selected: cmd.subscriptionId ?? match.key }
        return
      }
      if (match.line.kind !== "subscription") { envelope.handled = true; envelope.code = "not_a_subscription"; envelope.message = "This row is a workflow responsibility and cannot be changed here."; return }
      if (!match.connected) { envelope.handled = true; envelope.code = "machine_disconnected"; envelope.message = `${match.kernel.name} is not connected.`; return }
      const row = match.line.row
      if (cmd.action === "pause" || cmd.action === "resume") {
        const wantPaused = cmd.action === "pause"
        envelope.handled = true
        envelope.detail = { subscription_id: row.subscriptionId, paused: wantPaused }
        if (row.paused !== wantPaused) envelope.pending = actions.pause.run(match, row).then(() => undefined)
      } else if (cmd.action === "test") {
        envelope.handled = true
        envelope.pending = test(match, row).then(result => { envelope.detail = { subscription_id: row.subscriptionId, result } })
      } else if (cmd.action === "set_mode" && cmd.mode) {
        envelope.handled = true
        envelope.detail = { subscription_id: row.subscriptionId, mode: cmd.mode }
        if (row.mode !== cmd.mode) envelope.pending = actions.mode.run(match, row, cmd.mode).then(() => undefined)
      } else if (cmd.action === "change_subscriber" && cmd.agentId) {
        if (row.target.kind !== "agent" || row.responsibleFor) { envelope.handled = true; envelope.code = "cannot_change_subscriber"; envelope.message = "This subscription's subscriber cannot be changed here."; return }
        const agents = match.kernel.projects.flatMap(project => project.rooms).find(room => room.room.id === match.roomId)?.agents ?? []
        const targetAgent = agents.find(agent => agent.id === cmd.agentId || agent.name.trim().toLowerCase() === cmd.agentId!.trim().toLowerCase())
        if (!targetAgent) { envelope.handled = true; envelope.code = "agent_not_found"; envelope.message = `No agent "${cmd.agentId}" in this Room.`; return }
        envelope.handled = true
        envelope.detail = { subscription_id: row.subscriptionId, agent: targetAgent.id }
        envelope.pending = actions.move.run(match, row, targetAgent.id).then(() => undefined)
      } else if (cmd.action === "remove") {
        if (row.responsibleFor) { envelope.handled = true; envelope.code = "cannot_remove"; envelope.message = "This subscription follows a workflow's responsible agent and cannot be removed here."; return }
        envelope.handled = true
        envelope.detail = { subscription_id: row.subscriptionId, removed: true }
        envelope.pending = actions.remove.run(match, row).then(() => undefined)
      }
    }
    host.addEventListener(SETTINGS_COMMAND_EVENT, listener)
    return () => host.removeEventListener(SETTINGS_COMMAND_EVENT, listener)
  })
  const subscriptionColumns = useMemo<readonly DataTableColumn<SubscriptionEntry>[]>(() => [
    { key: "subscriber", label: "Subscriber", width: "21%", sort: { value: entry => rowWords(entry, kernels).who } },
    { key: "source", label: "Source", width: "22%", sort: { value: entry => rowWords(entry, kernels).source } },
    { key: "filter", label: "Only when", width: "19%", sort: { value: entry => rowWords(entry, kernels).filter } },
    { key: "lastFired", label: "Last fired", width: "12%", align: "right", numeric: true, sort: { value: entry => rowWords(entry, kernels).lastFiredAtMs, defaultDirection: "descending" } },
    { key: "fired", label: "Fired", width: "8%", align: "right", numeric: true, sort: { value: entry => rowWords(entry, kernels).fired, defaultDirection: "descending" } },
    { key: "health", label: "Health", width: "18%", sort: { value: entry => healthWords[rowWords(entry, kernels).health] } },
    { key: "actions", label: "Actions", srOnly: true, width: "calc(var(--px) * 34)" },
  ], [kernels])
  const phone = useCompact()
  return <div ref={root} className="center-split" data-has-inspector={inspected && !phone ? "true" : undefined} role="tabpanel" data-subscriptions-view>
    <DataTable
      columns={subscriptionColumns}
      rows={entries}
      hasActions
      empty={known ? <div className="placeholder-view"><strong>No subscriptions yet</strong><p>Ask an agent to watch a source for you.</p></div> : null}
      scroll={{}}
      renderRow={entry => {
        const words = rowWords(entry, kernels)
        const flagged = words.health !== "ok" && words.health !== "paused", row = entry.line.kind === "subscription" ? entry.line.row : null
        return <tr key={entry.key} data-select={row?.subscriptionId ?? (entry.line.kind === "person" ? entry.line.responsibility.workflowId : undefined)} aria-selected={entry.key === selected} onClick={event => { if (!(event.target as Element).closest("button")) event.currentTarget.querySelector<HTMLButtonElement>("[data-action=inspect]")?.click() }}>
          {/* The row opens its inspector from the keyboard too: the subscriber is its button (Enter or Space). */}
          <th scope="row"><ActionControl action="notifications.subscription"><button type="button" className="center-row-open" data-action="inspect" aria-expanded={entry.key === selected} onClick={event => { event.currentTarget.focus(); select(entry.key) }}>{identity(words.who, words.where)}</button></ActionControl></th>
          <td>{identity(words.source, words.sourceDetail)}</td>
          <td>{words.filter}</td>
          {row?.source?.kind === "feed" ? <FeedDelivery navigator={navigator} entry={entry} row={row} now={now} status={healthWords[words.health]} /> : <>
            <td data-align="right" data-numeric="true">{when(words.lastFiredAtMs, now)}</td>
            <td data-align="right" data-numeric="true">{words.fired}</td>
            <td>{flagged ? <span className="machines-status"><span className="machines-status-failed">{healthWords[words.health]}</span></span> : <span className={words.health === "paused" ? "machines-status machines-status-paused" : "machines-status"}>{healthWords[words.health]}</span>}</td>
          </>}
          <td>{row && entry.connected ? <RowMenu entry={entry} row={row} who={words.who} actions={actions} test={() => void test(entry, row).catch(() => {})} /> : <span className="machines-menu-slot" aria-hidden="true" />}</td>
        </tr>
      }}
    />
    {inspected ? <Inspector entry={inspected} words={rowWords(inspected, kernels)} now={now} tested={tested.get(inspected.key) ?? null} trace={trace}
      close={() => select(null)} test={inspectedRow && inspected.connected ? () => void test(inspected, inspectedRow).catch(() => {}) : null} pause={inspectedRow && inspected.connected ? () => void actions.pause.run(inspected, inspectedRow) : null} setMode={inspectedRow && inspected.connected ? mode => void actions.mode.run(inspected, inspectedRow, mode) : null} openTurn={openTurn} /> : null}
  </div>
})

const Inspector = memo(function Inspector({ entry, words, now, tested, trace, close, test, pause, setMode, openTurn }: {
  readonly entry: SubscriptionEntry; readonly words: ReturnType<typeof rowWords>; readonly now: number; readonly tested: string | null; readonly trace: readonly NotificationTraceLine[]
  readonly close: () => void; readonly test: (() => void) | null; readonly pause: (() => void) | null; readonly setMode: ((mode: NotificationSubscriptionMode) => void) | null; readonly openTurn: (entry: SubscriptionEntry, turn: NotificationTraceTurn) => void
}) {
  const row = entry.line.kind === "subscription" ? entry.line.row : null
  return <ServiceInspector className="workflow-inspector workflow-settings-inspector center-inspector" label="Subscription" back={close}>
    <header className="workflow-inspector-head"><span><small>Subscription</small><strong>{words.who} ← {words.source}</strong></span><ActionControl action="notifications.subscription"><button type="button" className="window-action" aria-label="Close" onClick={close}><Icon name="close" /></button></ActionControl></header>
    <div className="workflow-inspector-body"><div className="workflow-settings">
      <section className="workflow-settings-section"><header><span>Why it exists</span></header><p className="center-text">{words.why}</p></section>
      <section className="workflow-settings-section"><header><span>Only when</span></header><p className="center-text">{words.filter}</p></section>
      {row?.mode ? <section className="workflow-settings-section"><header><span>When it arrives</span></header>
        <div className="workflow-settings-actions" role="group" aria-label="When it arrives">
          {modeChoices.map(choice => <ActionControl key={choice.mode} action="notifications.subscription"><button type="button" className="button-secondary" data-action={`mode:${choice.mode}`} aria-pressed={row.mode === choice.mode} disabled={!setMode} onClick={() => { if (row.mode !== choice.mode) setMode?.(choice.mode) }}>{choice.label}</button></ActionControl>)}
        </div>
        <p className="center-text">{row.mode === "steer" ? "It joins the turn the agent is working on." : "It waits for the agent's turn to end. A waiting notice has a Steer button."}</p></section> : null}
      {row ? <section className="workflow-settings-section"><header><span>Recent events</span></header>
        <ol className="center-trace">
          {tested ? <li><time>Now</time><span><strong>Test</strong><small>{tested}</small></span></li> : null}
          {trace.map(line => <li key={line.occurrenceId}><time>{when(line.atMs, now)}</time><span><strong>{line.title}</strong><small>{outcomeWords(line, words.who)}</small></span>
            {line.outcome === "delivered" && line.turn ? <ActionControl action="notifications.subscription"><button type="button" className="button-secondary" data-action="open-turn" onClick={() => openTurn(entry, line.turn!)}>Open turn</button></ActionControl> : null}</li>)}
        </ol>
      </section> : null}
      {row && test && pause ? <div className="workflow-settings-actions"><ActionControl action="notifications.subscription"><button type="button" className="button-secondary" data-action="test" onClick={test}>Test</button></ActionControl><ActionControl action="notifications.subscription"><button type="button" className="button-secondary" data-action="pause" onClick={pause}>{row.paused ? "Resume" : "Pause"}</button></ActionControl></div> : null}
    </div></div>
  </ServiceInspector>
})
