// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { Checkbox } from "../../design-system/Checkbox.js"
import { OpenArea } from "../../design-system/OpenArea.js"
import { ToolbarButton } from "../../design-system/ToolbarButton.js"
import { TextField } from "../../design-system/TextField.js"
import { ActionButton } from "../../design-system/ActionButton.js"
import { ServiceSection } from "../service-section.js"
// NC-13 / NC-18: making or changing a source. A utility agent in a Room of its own on the chosen machine
// writes the watcher with the chariox.watcher tools; the left side is that conversation, the right
// side the watcher it made: its sentence, what it reads now and its dry run. Nothing runs on a schedule
// and nothing is delivered until Turn on.
import { memo, useEffect, useRef, useState, useSyncExternalStore } from "react"
import type { WatcherSummary } from "@chariox/kernel-client/notifications"
import { launchOf, resolveNewRoom, type AgentRef, type Navigator, type OutlineKernel, type RoomSession } from "@chariox/terminal-domain"
import { ActionControl } from "../action-control.js"
import { sourceKernels, type SourcesInventory } from "../data/use-notification-sources.js"
import { Icon } from "../icon.js"
import { RoomTranscript } from "../room-transcript.js"
import { reportUiError } from "../ui-error.js"
import { useSettingsCommands } from "../ui-actions/settings-commands.js"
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
  ["code", "A log shows an error", "Wake Log scout when server.log shows a new error"],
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
  const root = useRef<HTMLDivElement>(null)
  const launch = useSyncExternalStore(
    kernel ? navigator.launch.subscribe : noopSubscribe,
    () => (kernel ? launchOf(navigator.launch.get(), kernel.id) : null),
  )
  useEffect(() => { if (kernel) navigator.warmLaunch(kernel.id) }, [navigator, kernel?.id])
  const form = kernel && launch ? resolveNewRoom({ kernelId: kernel.id, kernelName: kernel.name, launch, alias: "", picks: {}, now: Date.now() }) : null
  const begin = async (overrideText?: string, overrideKernel?: OutlineKernel) => {
    const targetKernel = overrideKernel ?? kernel
    const targetLaunch = targetKernel === kernel ? null : targetKernel ? launchOf(navigator.launch.get(), targetKernel.id) : null
    const targetForm = targetKernel === kernel ? form : targetKernel && targetLaunch ? resolveNewRoom({ kernelId: targetKernel.id, kernelName: targetKernel.name, launch: targetLaunch, alias: "", picks: {}, now: Date.now() }) : null
    const promptText = (overrideText ?? text).trim()
    if (!targetKernel || !targetForm?.create.ready || !promptText) return
    setProgress("Starting…")
    try {
      const options = { ...targetForm.create.options, alias: builderAlias(targetKernel, promptText), agentName: "Source builder" }
      const agent = await navigator.prompts.createRoom(targetKernel.id, options, setProgress)
      await navigator.prompts.submit({ kind: "agent", source: "explicit", agent }, builderPrompt(promptText), [])
      start({ kernelId: agent.kernelId, sessionId: agent.sessionId, agentId: agent.agentId })
    } catch (error) {
      reportUiError("notification-sources.create", error)
      setProgress("Could not start the conversation. Try again.")
    }
  }
  useSettingsCommands(root, envelope => {
    if (envelope.command.kind !== "notificationsSource") return
    const cmd = envelope.command
    if (cmd.action === "cancel") {
      envelope.handled = true
      cancel()
      envelope.detail = { cancelled: true }
    } else if (cmd.action === "example") {
      const wanted = cmd.example?.trim().toLowerCase()
      const hit = wanted ? sourceExamples.find(([, title]) => title.toLowerCase() === wanted) : sourceExamples[0]
      if (!hit) { envelope.handled = true; envelope.code = "example_not_found"; envelope.message = `No source example "${cmd.example}".`; return }
      envelope.handled = true
      setText(hit[2])
      envelope.detail = { example: hit[1], prompt: hit[2] }
    } else if (cmd.action === "start") {
      const targetKernel = cmd.machine
        ? kernels.find(entry => entry.id === cmd.machine || entry.name.trim().toLowerCase() === cmd.machine!.trim().toLowerCase())
        : kernel
      if (!targetKernel) { envelope.handled = true; envelope.code = "machine_not_found"; envelope.message = "No connected machine supports watchers."; return }
      const promptText = (cmd.prompt ?? text).trim()
      if (!promptText) { envelope.handled = true; envelope.code = "invalid_input"; envelope.message = "prompt is required to start building a source."; return }
      if (cmd.machine) setChosen(targetKernel.id)
      if (cmd.prompt !== undefined) setText(cmd.prompt)
      envelope.handled = true
      envelope.detail = { started: true, machine: targetKernel.name }
      envelope.pending = begin(promptText, targetKernel)
    }
  })
  const unready = !kernel ? "Connect a machine first." : form && !form.create.ready ? form.create.reason : null
  return <div ref={root} className="center-create" role="tabpanel" data-source-create>
    <h2>What do you want to watch?</h2>
    <div className="prompt-box center-prompt"><textarea className="prompt-composer" data-create-prompt rows={2} placeholder="Describe it in your own words…" value={text} onChange={event => setText(event.currentTarget.value)} onKeyDown={event => { if (event.key === "Enter" && !event.shiftKey) { event.preventDefault(); void begin() } }} />
      <span className="prompt-toolbar"><ActionControl action="notifications.source"><ToolbarButton className="send-button" data-action="create-send" label="Start" disabled={!text.trim() || unready !== null || progress === "Starting…"} onClick={() => void begin()}><Icon name="send" /></ToolbarButton></ActionControl></span></div>
    {kernel ? <span className="center-runs-on">Runs on <FilesKernelPicker kernels={kernels} selected={kernel} choose={setChosen} label={`Runs on ${kernel.name}`} /></span> : null}
    {progress ?? unready ? <p className="center-text workflow-settings-muted" data-create-status>{progress ?? unready}</p> : null}
    <div className="center-examples">{sourceExamples.map(([icon, title, prompt]) => <ActionControl key={title} action="notifications.source"><OpenArea className="center-example" data-example={title} onClick={() => setText(prompt)}><Icon name={icon} /><strong>{title}</strong><small>{prompt}</small></OpenArea></ActionControl>)}</div>
    <ActionControl action="notifications.source"><ActionButton kind="secondary" data-action="create-cancel" onClick={cancel}>Back to sources</ActionButton></ActionControl>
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
  const root = useRef<HTMLDivElement>(null)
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
  const say = async (overrideText?: string) => {
    const text = (overrideText ?? change).trim()
    if (!text) return
    try { await navigator.prompts.submit({ kind: "agent", source: "explicit", agent }, text, []); setChange("") }
    catch (error) { reportUiError("notification-sources.change", error); notify("Could not send the change. Try again.") }
  }
  const act = async (work: Parameters<SourcesChange>[0], failure: string) => {
    setBusy(true)
    const changed = await changeSources(work)
    setBusy(false)
    if (changed) done(); else notify(failure)
  }
  const turnOn = (made: WatcherSummary, overrideName?: string, overrideSubscribers?: readonly string[]) => {
    const chosenHear = overrideSubscribers
      ? new Set(people.filter(entry => overrideSubscribers.some(wanted => entry.agentId === wanted || entry.name.trim().toLowerCase() === wanted.trim().toLowerCase())).map(entry => entry.agentId))
      : hear
    return act(sources => sources.turnOn(building.kernelId, made, (overrideName ?? name)?.trim() || made.manifest.name, people.filter(entry => chosenHear.has(entry.agentId)), following), "Could not turn it on. Try again.")
  }
  const discard = () => act(async sources => {
    if (watcher) await sources.remove(building.kernelId, watcher.watcher_id)
    const archived = await navigator.changeRoom(building.kernelId, building.sessionId, { kind: "archive" })
    if (!archived.changed) throw Error(archived.reason)
  }, "Could not discard it. Try again.")
  const dry = !building.repairing || watcher?.state === "draft" ? watcher?.dry_run : undefined
  useSettingsCommands(root, envelope => {
    if (envelope.command.kind !== "notificationsSource") return
    const cmd = envelope.command
    if (cmd.action === "cancel") {
      envelope.handled = true
      done()
      envelope.detail = { cancelled: true }
    } else if (cmd.action === "discard") {
      if (building.watcherId) { envelope.handled = true; envelope.code = "cannot_discard"; envelope.message = "An existing source cannot be discarded; use cancel to return to sources."; return }
      envelope.handled = true
      envelope.detail = { discarded: true }
      envelope.pending = discard()
    } else if (cmd.action === "send_change") {
      const promptText = (cmd.prompt ?? change).trim()
      if (!promptText) { envelope.handled = true; envelope.code = "invalid_input"; envelope.message = "prompt is required for send_change."; return }
      envelope.handled = true
      envelope.detail = { sent: true }
      envelope.pending = say(promptText)
    } else if (cmd.action === "turn_on") {
      if (!watcher || !dry) { envelope.handled = true; envelope.code = "preview_not_ready"; envelope.message = "The source preview is not ready yet."; return }
      envelope.handled = true
      envelope.detail = { watcher_id: watcher.watcher_id, name: (cmd.name ?? name)?.trim() || watcher.manifest.name }
      envelope.pending = turnOn(watcher, cmd.name, cmd.subscribers)
    }
  })
  // A new source can be thrown away with its Room; a source being changed keeps both.
  const leave = building.watcherId
    ? <ActionControl action="notifications.source"><ActionButton kind="secondary" data-action="create-back" disabled={busy} onClick={done}>Back to sources</ActionButton></ActionControl>
    : <ActionControl action="notifications.source"><ActionButton kind="secondary" data-action="create-discard" disabled={busy} onClick={() => void discard()}>Discard</ActionButton></ActionControl>
  return <div ref={root} className="center-build" role="tabpanel" data-source-build>
    <section className="center-talk" aria-label="Conversation">
      {session ? <BuilderTalk session={session} agentId={building.agentId} /> : null}
      <div className="prompt-box center-prompt"><textarea className="prompt-composer" data-change-prompt rows={1} placeholder="Change it: “only on weekdays”, “check less often”…" value={change} onChange={event => setChange(event.currentTarget.value)} onKeyDown={event => { if (event.key === "Enter" && !event.shiftKey) { event.preventDefault(); void say() } }} /><span className="prompt-toolbar"><ActionControl action="notifications.source"><ToolbarButton className="send-button" label="Send" disabled={!change.trim()} onClick={() => void say()}><Icon name="send" /></ToolbarButton></ActionControl></span></div>
    </section>
    <ServiceSection label="Preview"><section className="center-preview" aria-label="Preview" data-source-preview>
      {watcher && dry ? <>
        <p className="center-sentence">{previewSentence(watcher, machine)}</p>
        <section className="workflow-settings-section"><header><span>Current reading</span></header><p className="center-text" data-reading>{dry.reading ?? watcher.reading ?? "Nothing to read yet"}</p></section>
        <section className="workflow-settings-section"><header><span>{dry.history ? dry.events.length === 0 ? "Would not have fired in the last 24 hours" : `Would have fired ${dry.events.length === 1 ? "once" : `${dry.events.length} times`} in the last 24 hours` : "Last 24 hours"}</span></header>
          <ol className="center-dry" data-dry-run>{dry.history ? null : <li>What it watches keeps no history, so it can only be read as it is now.</li>}{dry.events.map((event, index) => <li key={index}>{event.text}</li>)}{!dry.history && dry.events.length === 0 ? <li>Now it would not fire.</li> : null}</ol></section>
        <section className="workflow-settings-section"><header><span>Name</span></header><TextField data-create-name aria-label="Name" value={name ?? watcher.manifest.name} onChange={event => setName(event.currentTarget.value)} /></section>
        <section className="workflow-settings-section"><header><span>Who should hear about it?</span></header>
          {people.length === 0 ? <p className="center-text workflow-settings-muted">No agents on {machine} yet.</p> : people.map(person => <label key={person.agentId} className="workflow-inspector-check"><Checkbox data-hear={person.agentId} checked={hear.has(person.agentId)} onChange={event => { const checked = event.currentTarget.checked; const next = new Set(hear); if (checked) next.add(person.agentId); else next.delete(person.agentId); setPicked(next) }} /><span>{person.name}</span><small className="workflow-settings-muted">{person.where}</small></label>)}
        </section>
        <div className="workflow-settings-actions">{leave}<ActionControl action="notifications.source"><ActionButton kind="inverted" data-action="create-accept" disabled={busy} onClick={() => void turnOn(watcher)}>{watcher.state === "active" ? "Keep it" : "Turn on"}</ActionButton></ActionControl></div>
      </> : <div className="placeholder-view"><Icon name="search" /><h2>Building your source</h2><p>The preview shows what it reads and when it would have fired.</p>
        <div className="workflow-settings-actions">{leave}</div></div>}
    </section></ServiceSection>
  </div>
})

const BuilderTalk = memo(function BuilderTalk({ session, agentId }: { readonly session: RoomSession; readonly agentId: string }) {
  const transcript = useSyncExternalStore(session.state.subscribe, () => session.state.get().transcripts[agentId])
  return <div className="agent-terminal">{transcript ? <RoomTranscript agentId={agentId} transcript={transcript} session={session} /> : <p className="pane-transcript-progress">Working…</p>}</div>
})
