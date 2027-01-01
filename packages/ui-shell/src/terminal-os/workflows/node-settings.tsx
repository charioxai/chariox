// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The prototype's Node inspector. Drafts stay local; Save sends an acknowledged kernel design op.
import { memo, useEffect, useRef, useState, useSyncExternalStore, type CSSProperties } from "react"
import { reportUiError } from "../ui-error.js"
import { formatRollbackReason } from "../data/use-action.js"
import { workflowRefusal } from "../data/workflow-refusals.js"
import type {
  KernelId,
  Navigator,
  RoomSession,
  PromptAgentConfiguration,
  PromptAttachment,
  ProviderAccountProfile,
  WorkflowDesignNodePatch,
} from "@chariox/terminal-domain"
import { launchOf, providerAccountProfilesForProvider, providerFamilyName, turnOnlyStop } from "@chariox/terminal-domain"
import { promptFailureText } from "@chariox/terminal-domain/dist/prompt/prompt-failure-text.js"
import type { RuntimeAgentSummary, RuntimeWorkflowNodeSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"
import { RoomTranscript } from "../room-transcript.js"
import { useStore } from "../use-store.js"
import { useProviderRegistry } from "../use-provider-registry.js"
import { useStopTurn } from "../use-stop-turn.js"
import { useWorkflowCommands, type WorkflowInspectorTab } from "./workflow-commands.js"
import type { WorkflowSession } from "../data/workflow-session.js"
import { nextEndpointAlias } from "./workflow-alias.js"
import { workflowNodeAgentName, workflowNodeCustomAlias, workflowNodeDisplayName } from "./workflow-node-name.js"
import { terminalContextMeterState } from "../../terminal-context-usage.js"
import { readPromptFiles } from "../prompt-attachments.js"
import { SchemaControl } from "./schema-control.js"

export const NodeSettings = memo(function NodeSettings({ node, workflow, agent, controller, room, navigator, kernelId, roomId, requestedTab }: {
  readonly node: RuntimeWorkflowNodeSummary; readonly workflow: RuntimeWorkflowSummary; readonly agent: RuntimeAgentSummary | undefined
  readonly controller: WorkflowSession; readonly room: RoomSession; readonly navigator: Navigator; readonly kernelId: KernelId; readonly roomId: string
  readonly requestedTab?: { readonly id: number; readonly tab: WorkflowInspectorTab } | null
}) {
  const hostRef = useRef<HTMLDivElement>(null)
  const [tab, setTab] = useState<string>(() => requestedTab?.tab ?? "configuration")
  useEffect(() => { if (requestedTab) setTab(requestedTab.tab) }, [requestedTab?.id])
  const customAlias = workflowNodeCustomAlias(node)
  const agentDisplayName = workflowNodeAgentName(agent?.alias, node.agent_id)
  const [alias, setAlias] = useState(customAlias)
  const [instructions, setInstructions] = useState(node.instructions ?? "")
  const [maxTurns, setMaxTurns] = useState(node.max_turns?.toString() ?? "")
  const turnLimit = maxTurns.trim() === "" ? null : Number(maxTurns)
  const turnLimitValid = turnLimit === null || Number.isSafeInteger(turnLimit) && turnLimit >= 1
  const [confirmDelete, setConfirmDelete] = useState(false)
  const [steering, setSteering] = useState("")
  const [notice, setNotice] = useState<{ readonly text: string; readonly error?: boolean } | null>(null)
  const [busy, setBusy] = useState(false)
  const [configuration, setConfiguration] = useState<PromptAgentConfiguration | null>(null)
  const [attachments, setAttachments] = useState<readonly PromptAttachment[]>([])
  const fileInput = useRef<HTMLInputElement>(null)
  const workflowState = useStore(controller.state)
  const context = terminalContextMeterState(node.agent_id ? workflowState.providerRuns.get(node.agent_id) ?? null : null, null)
  useEffect(() => { setAlias(customAlias) }, [customAlias, node.id])
  useEffect(() => { setInstructions(node.instructions ?? "") }, [node.instructions])
  useEffect(() => { setMaxTurns(node.max_turns?.toString() ?? "") }, [node.max_turns])
  useEffect(() => {
    let current = true
    setConfiguration(null)
    if (node.agent_id) void navigator.prompts.configuration({ kernelId, sessionId: roomId, agentId: node.agent_id }).then(value => { if (current) setConfiguration(value) }).catch(error => { if (current) reportUiError("workflow.node-configuration", error) })
    return () => { current = false }
  }, [navigator, kernelId, roomId, node.agent_id, agent?.provider, agent?.account_profile, agent?.model, agent?.variant, agent?.mode, agent?.permission])
  const state = useStore(room.state)
  const roomAgent = state.agents.find(candidate => candidate.id === node.agent_id)
  useProviderRegistry()
  const provider = configuration?.provider ?? agent?.provider
  const accountProfile = configuration?.accountProfile ?? agent?.account_profile
  const workerKernelId = (configuration?.workerKernelId && configuration.workerKernelId !== kernelId ? configuration.workerKernelId : null) as KernelId | null
  const homeAccounts = useSyncExternalStore(
    navigator.launch.subscribe,
    () => launchOf(navigator.launch.get(), kernelId).catalog?.accounts ?? null,
  )
  const workerAccounts = useSyncExternalStore(
    navigator.launch.subscribe,
    () => (workerKernelId ? launchOf(navigator.launch.get(), workerKernelId).catalog?.accounts ?? null : null),
  )
  const needsWorkerAccountLookup = Boolean(
    workerKernelId
    && accountProfile?.trim()
    && accountProfile.trim() !== "default"
    && !findNodeAccountProfile(provider, accountProfile, homeAccounts, true),
  )
  useEffect(() => {
    if (node.agent_id && !homeAccounts) navigator.warmLaunch?.(kernelId)
  }, [navigator, node.agent_id, kernelId, homeAccounts])
  useEffect(() => {
    if (node.agent_id && workerKernelId && needsWorkerAccountLookup && !workerAccounts) navigator.warmLaunch?.(workerKernelId)
  }, [navigator, node.agent_id, workerKernelId, needsWorkerAccountLookup, workerAccounts])
  const account = nodeAccountDisplay(provider, accountProfile, homeAccounts, workerAccounts)
  const parameters: readonly (readonly [string, string])[] = [
    ["Provider", provider || "—"],
    ...(account ? [["Account", account] as const] : []),
    ["Model", (configuration?.model ?? agent?.model) || "—"],
    ["Variant", (configuration?.effort ?? agent?.variant) || "—"],
    ["Permissions", (configuration?.permission ?? agent?.permission) || "—"],
    ["Mode", (configuration?.mode ?? agent?.mode) || "—"],
    ["Machine", (navigator.kernels.get().byId[kernelId]?.name ?? kernelId) || "—"],
  ]
  const act = async (action: () => Promise<unknown>, message: string) => {
    if (busy) return
    setBusy(true); setNotice(null)
    try { await action(); setNotice({ text: message }) }
    catch (error) { reportUiError("workflow.node-settings", error); setNotice({ text: formatRollbackReason("Couldn’t save this change", workflowRefusal(error)), error: true }) }
    finally { setBusy(false) }
  }
  const working = roomAgent?.status === "working"
  const nodeAgent = node.agent_id ? { kernelId, sessionId: roomId, agentId: node.agent_id } : null
  const stopTurn = useStopTurn(navigator, nodeAgent)
  const stopFailure = useSyncExternalStore(
    navigator.prompts.failures.subscribe,
    () => (node.agent_id
      ? navigator.prompts.failures.get().find(failure => failure.action === "stop" && failure.agent.kernelId === kernelId && failure.agent.sessionId === roomId && failure.agent.agentId === node.agent_id)
      : undefined),
  )
  // The Stop belongs to the Navigator, so its progress and refusal show here whichever pane is visible. It is a line of
  // its own: the inspector's notice and the Stop's outcome each last until their own next event, so neither hides the other.
  const stopOutcomeText = stopFailure ? Object.values(promptFailureText(stopFailure)).join(" ") : null
  const stopOutcome = stopTurn.stopping ? "Stopping…" : stopOutcomeText
  useEffect(() => { if (stopOutcomeText) reportUiError("workflow.node-stop", stopOutcomeText) }, [stopOutcomeText])
  const stop = working && !steering.trim() && attachments.length === 0
  const target = { kind: "workflowNode" as const, node: { kernelId, sessionId: roomId, workflowId: workflow.id, nodeId: node.id } }
  const steer = () => stop ? nodeAgent && stopTurn.stop(nodeAgent, turnOnlyStop, () => setNotice({ text: "This turn had already ended, so nothing was stopped." })) : void act(async () => { await navigator.prompts.submit(target, steering, attachments); setSteering(""); setAttachments([]) }, "Prompt sent")
  const patch = (patch: WorkflowDesignNodePatch, message: string) => void act(() => controller.design({ kind: "node_update", workflow_id: workflow.id, node_id: node.id, patch }), message)
  useWorkflowCommands(hostRef, envelope => {
    if (envelope.command.kind !== "nodeSteer" || envelope.command.action !== "clear_attachments") return
    const wanted = envelope.command.node.trim().toLowerCase()
    if (node.id !== envelope.command.node && (node.public_label || "").trim().toLowerCase() !== wanted) return
    envelope.handled = true
    setAttachments([])
    envelope.detail = { node: node.id, cleared_attachments: true }
  })
  return <div ref={hostRef} className="workflow-settings workflow-node-settings" data-workflow-node-settings data-node-id={node.id}>
    <nav className="workflow-settings-tabs" role="tablist" aria-label="Node inspector views">{[["configuration", "Configuration"], ["traces", "Traces"]].map(([id, label]) => <ActionControl key={id} action="workflow.inspect"><button type="button" role="tab" className={tab === id ? "active" : ""} aria-selected={tab === id} onClick={() => setTab(id!)}><span>{label}</span></button></ActionControl>)}</nav>
    <div role="tabpanel" aria-label={tab === "configuration" ? "Node configuration" : "Node traces"}>
      {tab === "configuration" ? <>
        <dl className="workflow-node-parameters" aria-label="Agent parameters">{parameters.map(([label, value]) => <Parameter key={label} label={label!} value={value!} />)}</dl>
        <label className="workflow-inspector-text"><span>Alias</span><input className="ui-input" data-node-field="aliasDraft" value={alias} placeholder={agentDisplayName || undefined} onChange={event => setAlias(event.target.value)} /></label>
        <div className="workflow-node-field-actions">
          <ActionControl action="workflow.node"><button type="button" className="button-inverted" disabled={busy} onClick={() => patch({ label: alias.trim() || null }, "Alias saved")}>Save alias</button></ActionControl>
          <ActionControl action="workflow.endpoint"><button type="button" className="button-secondary" disabled={busy} onClick={() => void act(() => controller.design({ kind: "endpoint_add", workflow_id: workflow.id, endpoint: { id: crypto.randomUUID(), alias: nextEndpointAlias(alias.trim() || agentDisplayName || node.id, (workflow.endpoints ?? []).map(endpoint => endpoint.alias)), entry_node_id: node.id } }), "Entry point added to this node")}><Icon name="plus" /><span>Add entry point</span></button></ActionControl>
        </div>
        <label className="workflow-inspector-text"><span>Internal instructions</span><textarea className="ui-textarea" data-node-field="instructionsDraft" rows={6} placeholder="Node-specific prompt or instructions" value={instructions} onChange={event => setInstructions(event.target.value)} /></label>
        <div className="workflow-node-field-actions"><ActionControl action="workflow.node"><button type="button" className="button-inverted" disabled={busy} onClick={() => patch({ instructions: instructions.trim() || null }, "Instructions saved")}>Save instructions</button></ActionControl></div>
        <div className="workflow-node-flags">{([
          ["can_complete_workflow_run", "Can complete workflow run"], ["can_emit_intermediate_run_output", "Can emit intermediate output"], ["wait_for_all_inputs", "Wait for all inputs"],
        ] as const).map(([field, label]) => <label key={field} className="workflow-inspector-check"><input type="checkbox" checked={node[field] === true} disabled={busy} onChange={event => patch({ [field]: event.target.checked }, "Node saved")} /><span>{label}</span></label>)}</div>
        {node.can_complete_workflow_run ? <SchemaControl notify={(text, error) => setNotice(text ? { text, error } : null)} workflow={workflow} label="Final output schema" assigned={workflow.run_output_schema_ref} controller={controller} assign={id => controller.design({ kind: "workflow_update", workflow_id: workflow.id, patch: { run_output_schema_ref: id } })} /> : null}
        {node.can_emit_intermediate_run_output ? <SchemaControl notify={(text, error) => setNotice(text ? { text, error } : null)} workflow={workflow} label="Intermediate output schema" assigned={node.intermediate_output_schema_ref} controller={controller} assign={id => controller.design({ kind: "node_update", workflow_id: workflow.id, node_id: node.id, patch: { intermediate_output_schema_ref: id } })} /> : null}
        <label className="workflow-inspector-text"><span>Max turns</span><input className="ui-input" data-node-field="maxTurnsDraft" type="number" min={1} step={1} placeholder="Leave empty for no limit" value={maxTurns} onChange={event => setMaxTurns(event.target.value)} /></label>
        <div className="workflow-node-field-actions"><ActionControl action="workflow.node"><button type="button" className="button-inverted" disabled={busy || !turnLimitValid} onClick={() => patch({ max_turns: turnLimit }, "Turn limit saved")}>Save max turns</button></ActionControl></div>
        <div className="workflow-node-delete">{confirmDelete ? <><p>Delete this node from the workflow? The agent stays in the room.</p><div className="workflow-node-field-actions"><ActionControl action="workflow.node"><button type="button" className="button-secondary" onClick={() => setConfirmDelete(false)}>Cancel</button></ActionControl><ActionControl action="workflow.node"><button type="button" className="button-danger" data-solid="true" data-danger="true" disabled={busy} onClick={() => void act(async () => { await controller.design({ kind: "node_remove", workflow_id: workflow.id, node_id: node.id }) }, "Node deleted")}><Icon name="trash" /><span>Delete node</span></button></ActionControl></div></> : <ActionControl action="workflow.node"><button type="button" className="button-danger" data-danger="true" onClick={() => setConfirmDelete(true)}><Icon name="trash" /><span>Delete node</span></button></ActionControl>}</div>
      </> : <section className="workflow-node-traces" aria-label="Selected model trace">
        <header><span>{workflowNodeDisplayName(node, agent?.alias, "Agent")}</span><span className="workflow-node-trace-status">{roomAgent?.status ?? "idle"}</span></header>
        <div className="workflow-node-transcript">{node.agent_id && state.transcripts[node.agent_id] ? <RoomTranscript agentId={node.agent_id} transcript={state.transcripts[node.agent_id]!} roomNotices={state.roomNotices} session={room} /> : null}</div>
        <div className="workflow-node-trace-config" aria-label="Read-only trace configuration">{parameters.filter(([key]) => key !== "Machine" && key !== "Account").map(([key, value]) => <span key={key} title={`${key}: ${value} · Read-only`}>{value}</span>)}</div>
        <label className="workflow-inspector-text"><span>Steer this node agent</span><textarea className="ui-textarea" data-node-field="steeringDraft" rows={3} placeholder="Steer this node agent" value={steering} onChange={event => setSteering(event.target.value)} onKeyDown={event => { if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing && (steering.trim() || attachments.length)) { event.preventDefault(); event.currentTarget.closest(".workflow-node-traces")?.querySelector<HTMLButtonElement>("button[data-node-steer]")?.click() } }} /></label>
        {attachments.length ? <div className="workflow-node-attachments">{attachments.map(file => <span key={file.url}><Icon name="paperclip" />{file.filename}</span>)}<ActionControl action="workflow.node_steer"><button type="button" className="button-secondary button-compact" disabled={busy} onClick={() => setAttachments([])}>Clear attachments</button></ActionControl></div> : null}
        <input ref={fileInput} className="workflow-node-file-input" type="file" data-node-attachments multiple tabIndex={-1} aria-hidden="true" disabled={busy} onChange={event => { const files = Array.from(event.target.files ?? []); event.currentTarget.value = ""; void act(async () => setAttachments(await readPromptFiles(files)), "Files attached") }} />
        <NoticeLine line={stopOutcome} stop error={!stopTurn.stopping && Boolean(stopFailure)} />
        <div className="workflow-node-field-actions"><button type="button" className="button-secondary" aria-label="Attach files to this node" disabled={busy} onClick={() => fileInput.current?.click()}><Icon name="paperclip" /></button><button type="button" className="button-secondary" disabled aria-label="Voice input unavailable"><Icon name="mic" /></button><span className="prompt-context-ring" role="img" aria-label={context.label} title={context.label} style={{ "--context-used": `${context.percent}%` } as CSSProperties} /><ActionControl action="workflow.node_steer"><button type="button" className="button-inverted" data-node-steer aria-label={stop ? "Stop this node agent" : "Steer this node agent"} disabled={busy || stop && (stopTurn.stopping || stopTurn.accepted) || !working && !steering.trim() && !attachments.length} aria-busy={stopTurn.stopping || undefined} onClick={steer}><Icon name={stop ? "stop" : "send"} /></button></ActionControl></div>
      </section>}
    </div>
    <NoticeLine line={notice?.text ?? null} error={notice?.error} />
    {tab !== "traces" ? <NoticeLine line={stopOutcome} stop error={!stopTurn.stopping && Boolean(stopFailure)} /> : null}
  </div>
})

const NoticeLine = memo(function NoticeLine({ line, stop, error }: { readonly line: string | null; readonly stop?: boolean; readonly error?: boolean }) {
  const ref = useRef<HTMLParagraphElement>(null)
  useEffect(() => {
    if (error && line && typeof ref.current?.scrollIntoView === "function") ref.current.scrollIntoView({ block: "nearest" })
  }, [error, line])
  return <p ref={ref} className={`workflow-settings-notice${error ? " error" : ""}`} role={error ? "alert" : "status"} hidden={!line} data-stop-outcome={stop || undefined}>{line}</p>
})

const Parameter = memo(function Parameter({ label, value }: { readonly label: string; readonly value: string }) { return <><dt>{label}</dt><dd data-tooltip={value} data-tooltip-overflow="">{value}</dd></> })

function findNodeAccountProfile(
  provider: string | null | undefined,
  accountProfile: string | null | undefined,
  accounts: readonly ProviderAccountProfile[] | null | undefined,
  allowDefaultFallback: boolean,
): ProviderAccountProfile | undefined {
  const selectedProvider = provider?.trim() ?? ""
  const profileId = accountProfile?.trim() ?? ""
  if (!selectedProvider || !profileId || !accounts?.length) return undefined
  const profiles = providerAccountProfilesForProvider(selectedProvider, accounts)
  return profiles.find(profile => profile.profile_id === profileId)
    ?? (allowDefaultFallback && profileId === "default" ? profiles.find(profile => profile.is_default) : undefined)
}

/** Plain provider + account label from the home Accounts catalog (worker only for an unmatched named id), hiding missing, unconfigured, or raw internal ids. */
function nodeAccountDisplay(
  provider: string | null | undefined,
  accountProfile: string | null | undefined,
  homeAccounts: readonly ProviderAccountProfile[] | null | undefined,
  workerAccounts?: readonly ProviderAccountProfile[] | null | undefined,
): string | null {
  const selectedProvider = provider?.trim() ?? ""
  const profileId = accountProfile?.trim() ?? ""
  if (!selectedProvider || !profileId) return null
  const matched = findNodeAccountProfile(selectedProvider, profileId, homeAccounts, true)
    ?? (profileId !== "default" ? findNodeAccountProfile(selectedProvider, profileId, workerAccounts, false) : undefined)
  if (!matched || matched.auth_state === "not_configured") return null
  const accountName = matched.label.trim()
  if (!accountName || /^copy-/i.test(accountName)) return null
  const providerName = providerFamilyName(selectedProvider).trim()
  if (!providerName || accountName.localeCompare(providerName, "en", { sensitivity: "base" }) === 0) return accountName
  return `${providerName} · ${accountName}`
}
