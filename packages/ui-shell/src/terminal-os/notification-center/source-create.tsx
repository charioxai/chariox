// SPDX-License-Identifier: AGPL-3.0-only
import { ServiceSection } from "../service-section.js"
// NC-13 / NC-18: making or changing a source. A utility agent in a Room of its own on the chosen machine
// writes the watcher with the chariox.watcher tools; the left side is that conversation, the right
// side the watcher it made: its sentence, what it reads now and its dry run. Nothing runs on a schedule
// and nothing is delivered until Turn on.
import { memo, useEffect, useState, useSyncExternalStore } from "react"
import type { WatcherSummary } from "@chariox/kernel-client/notifications"
import { launchOf, resolveNewRoom, type AgentRef, type Navigator, type OutlineKernel, type RoomSession } from "@chariox/terminal-domain"
import { sourceKernels, type SourcesInventory } from "../data/use-notification-sources.js"
import { Icon } from "../icon.js"
import { RoomTranscript } from "../room-transcript.js"
import { reportUiError } from "../ui-error.js"
import { useProviderRegistry } from "../use-provider-registry.js"
import { FilesKernelPicker } from "../programs/files/files-kernel-picker.js"
import { builderAlias, kernelName, previewSentence } from "./sources-model.js"
import type { SourcesChange } from "./sources-table.js"

export const sourceExamples: readonly (readonly [icon: string, title: string, prompt: string])[] = [
  ["browser", "A page changes", "Tell me when the X100VI drops below €1,500 at fotokoch.de"],
  ["folder", "A new file arrives", "Wake Bookkeeper when a PDF lands in Downloads/Receipts"],
  ["paperclip", "An email arrives", "Tell me when the tax office writes to me"],
  ["history", "A feed has something new", "Wake Log scout when Hacker News mentions Chariox"],
  ["branch", "Someone asks for my review", "Wake Reviewer when I am asked to review a pull request"],
  ["code", "A log shows an error", "Wake Log scout when relay.log shows a new error"],
  ["stop", "A program ends", "Tell me when the training run finishes or crashes"],
  ["bolt", "A machine is in trouble", "Tell me when Workstation has less than 20 GB free"],
]

/** What the utility agent is asked; the person's words come last. */
export function builderPrompt(request: string): string {
  return [
    "You build a notification source for the Notification center on this machine.",
    "Write a watcher for the request below with the chariox.watcher tools (guide: workflows/events-and-supervision, Watchers): chariox.watcher.create it in this Room, then chariox.watcher.dry_run it.",
    "Do not activate it and do not subscribe anyone: the person turns it on. For a change, call chariox.watcher.create with its watcher_id and run a dry run again.",
    "For a poll, report the current reading on every successful check, even a valid empty result such as ‘No new mail’. If the page or data is unreadable or a required field is missing, exit with an error without reporting a reading, emitting events or updating the cursor. Test both paths before presenting the dry run.",
    "When what it watches keeps no history, also run the script by hand on a changed copy of what it reads and tell the person in one line what it would then fire.",
    "Tell the person what you do in short plain steps, without code, JSON or commands. Ask only what you cannot find out yourself. Secrets go through the Vault.",
    "",
    `The request: ${request}`,
  ].join("\n")
}

/** The conversation a source was built in; Change and Fix continue it for the source they name. */
export type Building = AgentRef & { readonly watcherId?: string; readonly repairing?: boolean }

const noopSubscribe = () => () => {}

export const SourcePrompt = memo(function SourcePrompt({ navigator, outline, start, cancel }: { readonly navigator: Navigator; readonly outline: readonly OutlineKernel[]; readonly start: (building: Building) => void; readonly cancel: () => void }) {
  useProviderRegistry()
  const kernels = sourceKernels(outline)
  const [chosen, setChosen] = useState<string | null>(null)
  const kernel = kernels.find(entry => entry.id === chosen) ?? kernels[0]
  const [text, setText] = useState("")
  const [progress, setProgress] = useState<string | null>(null)
  const launch = useSyncExternalStore(
    kernel ? navigator.launch.subscribe : noopSubscribe,
    () => (kernel ? launchOf(navigator.launch.get(), kernel.id) : null),
  )
  useEffect(() => { if (kernel) navigator.warmLaunch(kernel.id) }, [navigator, kernel?.id])
  const form = kernel && launch ? resolveNewRoom({ kernelId: kernel.id, kernelName: kernel.name, launch, alias: "", picks: {}, now: Date.now() }) : null
  const begin = async () => {
    if (!kernel || !form?.create.ready || !text.trim()) return
    setProgress("Starting…")
    try {
      const options = { ...form.create.options, alias: builderAlias(kernel, text), agentName: "Source builder" }
      const agent = await navigator.prompts.createRoom(kernel.id, options, setProgress)
      await navigator.prompts.submit({ kind: "agent", source: "explicit", agent }, builderPrompt(text.trim()), [])
      start({ kernelId: agent.kernelId, sessionId: agent.sessionId, agentId: agent.agentId })
    } catch (error) {
      reportUiError("notification-sources.create", error)
      setProgress("Could not start the conversation. Try again.")
    }
  }
  const unready = !kernel ? "Connect a machine first." : form && !form.create.ready ? form.create.reason : null
  return <div className="center-create" role="tabpanel" data-source-create>
    <h2>What do you want to watch?</h2>
    <div className="prompt-box center-prompt"><textarea className="prompt-composer" data-create-prompt rows={2} placeholder="Describe it in your own words…" value={text} onChange={event => setText(event.currentTarget.value)} onKeyDown={event => { if (event.key === "Enter" && !event.shiftKey) { event.preventDefault(); void begin() } }} />
      <span className="prompt-toolbar"><button type="button" className="send-button" data-action="create-send" aria-label="Start" disabled={!text.trim() || unready !== null || progress === "Starting…"} onClick={() => void begin()}><Icon name="send" /></button></span></div>
    {kernel ? <span className="center-runs-on">Runs on <FilesKernelPicker kernels={kernels} selected={kernel} choose={setChosen} label={`Runs on ${kernel.name}`} /></span> : null}
    {progress ?? unready ? <p className="center-text workflow-settings-muted" data-create-status>{progress ?? unready}</p> : null}
    <div className="center-examples">{sourceExamples.map(([icon, title, prompt]) => <button type="button" key={title} className="center-example" data-example={title} onClick={() => setText(prompt)}><Icon name={icon} /><strong>{title}</strong><small>{prompt}</small></button>)}</div>
    <button type="button" className="button-secondary" data-action="create-cancel" onClick={cancel}>Back to sources</button>
  </div>
})

/** The newest watcher the conversation made. */
export function builtWatcher(inventory: SourcesInventory | null, building: Building): WatcherSummary | null {
  const made = inventory?.watchers.filter(entry => entry.kernelId === building.kernelId && entry.watcher.session_id === building.sessionId).map(entry => entry.watcher) ?? []
  return (building.watcherId ? made.find(watcher => watcher.watcher_id === building.watcherId) : made.at(-1)) ?? null
}

/** Who can hear about a source: the agents of the person's Rooms on the watcher's machine, but not its builder. */
export function hearers(outline: readonly OutlineKernel[], building: Building): readonly { readonly roomId: string; readonly agentId: string; readonly name: string; readonly where: string }[] {
  const kernel = outline.find(entry => entry.id === building.kernelId)
  return (kernel?.projects ?? []).flatMap(project => project.rooms).filter(entry => entry.room.id !== building.sessionId)
    .flatMap(entry => entry.agents.map(agent => ({ roomId: entry.room.id, agentId: agent.id, name: agent.name, where: `${entry.room.title} · ${kernelName(outline, kernel!.id)}` })))
}

export const SourceBuild = memo(function SourceBuild({ navigator, outline, inventory, building, change: changeSources, done, notify }: { readonly navigator: Navigator; readonly outline: readonly OutlineKernel[]; readonly inventory: SourcesInventory | null; readonly building: Building; readonly change: SourcesChange; readonly done: () => void; readonly notify: (message: string) => void }) {
  const [session, setSession] = useState<RoomSession | null>(null)
  useEffect(() => {
    const room = navigator.openRoom(building.kernelId, building.sessionId)
    const lease = room.followAgents([building.agentId])
    setSession(room)
    return () => { lease.release(); void room.close() }
  }, [navigator, building.kernelId, building.sessionId, building.agentId])
  const watcher = builtWatcher(inventory, building)
  const [name, setName] = useState<string | null>(null)
  // Until the person ticks a box, who hears about it is who of these people follows it now: none for a new source.
  // Followers the screen does not offer, such as the builder's own Room, are left as they are.
  const people = hearers(outline, building)
  const following = (inventory?.subscriptions ?? []).filter(entry => entry.target_kind === "agent" && entry.source_kernel_id === building.kernelId && entry.source_id === watcher?.source_id
    && people.some(person => person.agentId === entry.agent_id && person.roomId === entry.session_id))
  const [picked, setPicked] = useState<ReadonlySet<string> | null>(null)
  const hear = picked ?? new Set(following.map(entry => entry.agent_id ?? ""))
  const [change, setChange] = useState("")
  const [busy, setBusy] = useState(false)
  const machine = kernelName(outline, building.kernelId)
  const agent: AgentRef = { kernelId: building.kernelId, sessionId: building.sessionId, agentId: building.agentId }
  const say = async () => {
    if (!change.trim()) return
    try { await navigator.prompts.submit({ kind: "agent", source: "explicit", agent }, change.trim(), []); setChange("") }
    catch (error) { reportUiError("notification-sources.change", error); notify("Could not send the change. Try again.") }
  }
  const act = async (work: Parameters<SourcesChange>[0], failure: string) => {
    setBusy(true)
    const changed = await changeSources(work)
    setBusy(false)
    if (changed) done(); else notify(failure)
  }
  const turnOn = (made: WatcherSummary) => act(sources => sources.turnOn(building.kernelId, made, name?.trim() || made.manifest.name, people.filter(entry => hear.has(entry.agentId)), following), "Could not turn it on. Try again.")
  const discard = () => act(async sources => {
    if (watcher) await sources.remove(building.kernelId, watcher.watcher_id)
    const archived = await navigator.changeRoom(building.kernelId, building.sessionId, { kind: "archive" })
    if (!archived.changed) throw Error(archived.reason)
  }, "Could not discard it. Try again.")
  const dry = !building.repairing || watcher?.state === "draft" ? watcher?.dry_run : undefined
  // A new source can be thrown away with its Room; a source being changed keeps both.
  const leave = building.watcherId
    ? <button type="button" className="button-secondary" data-action="create-back" disabled={busy} onClick={done}>Back to sources</button>
    : <button type="button" className="button-secondary" data-action="create-discard" disabled={busy} onClick={() => void discard()}>Discard</button>
  return <div className="center-build" role="tabpanel" data-source-build>
    <section className="center-talk" aria-label="Conversation">
      {session ? <BuilderTalk session={session} agentId={building.agentId} /> : null}
      <div className="prompt-box center-prompt"><textarea className="prompt-composer" data-change-prompt rows={1} placeholder="Change it: “only on weekdays”, “check less often”…" value={change} onChange={event => setChange(event.currentTarget.value)} onKeyDown={event => { if (event.key === "Enter" && !event.shiftKey) { event.preventDefault(); void say() } }} /><span className="prompt-toolbar"><button type="button" className="send-button" aria-label="Send" disabled={!change.trim()} onClick={() => void say()}><Icon name="send" /></button></span></div>
    </section>
    <ServiceSection label="Preview"><section className="center-preview" aria-label="Preview" data-source-preview>
      {watcher && dry ? <>
        <p className="center-sentence">{previewSentence(watcher, machine)}</p>
        <section className="workflow-settings-section"><header><span>Current reading</span></header><p className="center-text" data-reading>{dry.reading ?? watcher.reading ?? "Nothing to read yet"}</p></section>
        <section className="workflow-settings-section"><header><span>{dry.history ? dry.events.length === 0 ? "Would not have fired in the last 24 hours" : `Would have fired ${dry.events.length === 1 ? "once" : `${dry.events.length} times`} in the last 24 hours` : "Last 24 hours"}</span></header>
          <ol className="center-dry" data-dry-run>{dry.history ? null : <li>What it watches keeps no history, so it can only be read as it is now.</li>}{dry.events.map((event, index) => <li key={index}>{event.text}</li>)}{!dry.history && dry.events.length === 0 ? <li>Now it would not fire.</li> : null}</ol></section>
        <section className="workflow-settings-section"><header><span>Name</span></header><input className="ui-input" data-create-name aria-label="Name" value={name ?? watcher.manifest.name} onChange={event => setName(event.currentTarget.value)} /></section>
        <section className="workflow-settings-section"><header><span>Who should hear about it?</span></header>
          {people.length === 0 ? <p className="center-text workflow-settings-muted">No agents on {machine} yet.</p> : people.map(person => <label key={person.agentId} className="workflow-inspector-check"><input type="checkbox" data-hear={person.agentId} checked={hear.has(person.agentId)} onChange={event => { const checked = event.currentTarget.checked; const next = new Set(hear); if (checked) next.add(person.agentId); else next.delete(person.agentId); setPicked(next) }} /><span>{person.name}</span><small className="workflow-settings-muted">{person.where}</small></label>)}
        </section>
        <div className="workflow-settings-actions">{leave}<button type="button" className="button-inverted" data-action="create-accept" disabled={busy} onClick={() => void turnOn(watcher)}>{watcher.state === "active" ? "Keep it" : "Turn on"}</button></div>
      </> : <div className="placeholder-view"><Icon name="search" /><h2>Building your source</h2><p>The preview shows what it reads and when it would have fired.</p>
        <div className="workflow-settings-actions">{leave}</div></div>}
    </section></ServiceSection>
  </div>
})

const BuilderTalk = memo(function BuilderTalk({ session, agentId }: { readonly session: RoomSession; readonly agentId: string }) {
  const transcript = useSyncExternalStore(session.state.subscribe, () => session.state.get().transcripts[agentId])
  return <div className="agent-terminal">{transcript ? <RoomTranscript agentId={agentId} transcript={transcript} session={session} /> : <p className="pane-transcript-progress">Working…</p>}</div>
})
