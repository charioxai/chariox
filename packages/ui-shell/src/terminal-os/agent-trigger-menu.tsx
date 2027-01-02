// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { PhoneSheet } from "./phone-sheet.js"
import { Fragment, memo, useEffect, useId, useRef, useState, type ReactNode } from "react"
import { createPortal } from "react-dom"
import { plainFailureText, type AgentRef, type RoomBanner, type VisitorPermission, type VisitorPermissions } from "@chariox/terminal-domain"
import { createAgentHttpTriggerRequest, createAgentScheduleTriggerRequest, previewWorkflowScheduleRequest, readAgentVisitorAccessRequest, visitorPermissions } from "@chariox/terminal-domain/workflows"
import { ActionControl } from "./action-control.js"
import { reportUiError } from "./ui-error.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { HttpTriggerFields, ScheduleTriggerFields } from "./workflows/endpoint-trigger.js"
import { notificationMenuStyles } from "./notification-menu-styles.js"
import { installNotificationMenuStyles } from "./shell-sheets.js"

installNotificationMenuStyles(notificationMenuStyles)

type Ask = (request: Record<string, unknown>) => Promise<unknown>

/** What the owner should know before people use the address: each has an agent of their own, or none is answered. */
const VisitorAccess = memo(function VisitorAccess({ agent, ask, publicAddress, openToEverybody, choices }: { readonly agent: AgentRef; readonly ask: Ask; readonly publicAddress?: RoomBanner["publicAddress"]; readonly openToEverybody?: (open: boolean) => void; /** What the owner can allow; shown once the machine says that people are answered. */ readonly choices?: ReactNode }) {
  // Undefined until the machine has answered.
  const [refused, setRefused] = useState<string | null | undefined>(undefined), [failed, setFailed] = useState(false)
  const { sessionId, agentId } = agent
  const request = useRef(ask)
  request.current = ask
  useEffect(() => {
    let open = true
    request.current(readAgentVisitorAccessRequest(sessionId, agentId)).then(response => {
      const access = (response as { AgentVisitorAccessRead?: { refused: string | null } }).AgentVisitorAccessRead
      if (!access) throw Error("The machine did not say who can use this address.")
      if (open) { setRefused(access.refused); setFailed(false) }
    }).catch(error => {
      if (open) setFailed(true)
      reportUiError("agent.trigger", error)
    })
    return () => { open = false }
  }, [sessionId, agentId])
  const visitorsAllowed = refused === null && !failed
  const text = failed ? "Chariox could not check who can use this address."
    : refused === undefined ? ""
    : refused !== null ? `Only programs can use this address: ${refused}.`
    // Above the switches it is true whatever they say, so pressing one moves nothing.
    : `Each person who uses this address gets their own agent. ${choices
      ? "These agents can read this folder, and anything more only if you turn it on here."
      : "These agents can read this folder but not change it, and they cannot see each other's files."} Programs that call this address share one agent.`
  // Keep OpenToEverybody in one stable React slot so toggling open never unmounts the switch or moves keyboard focus.
  const showOpenToEverybody = Boolean(publicAddress && openToEverybody && (publicAddress.open || visitorsAllowed))
  return <><p className="workflow-settings-muted" data-visitor-access aria-live="polite">{text}</p>{showOpenToEverybody ? <OpenToEverybody address={publicAddress!} open={openToEverybody!} /> : null}{visitorsAllowed ? choices ?? null : null}</>
})

/** Each choice with what it means for the owner, in one sentence. */
const permissionWords: Readonly<Record<VisitorPermission, readonly [name: string, meaning: string]>> = {
  change_files: ["Change files", "Visitors can have files in this folder changed, and see what others left there."],
  apps: ["Apps", "Visitors can see and change what is in the Apps this agent uses."],
  connectors: ["Connectors", "Visitors can act through your accounts at the services this agent is connected to."],
  mcp_servers: ["MCP servers", "Visitors can use every tool of this agent's MCP servers."],
  browser: ["Browser", "Visitors can use this agent's Browser, also on websites where you are signed in."],
  vault: ["Vault", "Visitors can have this agent's passwords used while your Vault is unlocked."],
  other_rooms: ["Other Rooms", "Visitors can read your other Rooms and give work to the agents there."],
  other_machines: ["Other machines", "Visitors can have work done on your other machines."],
}

type Allow = (permission: VisitorPermission, allowed: boolean) => void

/** Everything is off until the owner turns it on; a machine that cannot keep to a choice does not offer it. */
const VisitorSwitches = memo(function VisitorSwitches({ access, allow }: { readonly access: VisitorPermissions; readonly allow: Allow }) {
  const id = useId()
  return <div role="group" className="visitor-permissions" aria-label="Visitors’ agents may use">
    {visitorPermissions.filter(permission => access[permission] !== undefined).map(permission => {
      const [name, meaning] = permissionWords[permission]
      const on = access[permission] === true
      return <Fragment key={permission}>
        <ActionControl action="agent.trigger"><button type="button" role="switch" aria-checked={on} aria-describedby={`${id}${permission}`} className="inner-list-row nav-row nav-row-compact" data-visitor-permission={permission} onClick={() => allow(permission, !on)}>
          <span className="settings-kernel-name">{name}</span><small className="nav-row-count">{on ? "On" : "Off"}</small></button></ActionControl>
        <p id={`${id}${permission}`} className="settings-accounts-note">{meaning}</p>
      </Fragment>
    })}
  </div>
})

/** Off until the owner opens it. The machine has the address from Cloud, and it stays the same when it is closed and opened again. */
const OpenToEverybody = memo(function OpenToEverybody({ address, open }: { readonly address: NonNullable<RoomBanner["publicAddress"]>; readonly open: (open: boolean) => void }) {
  const id = useId()
  const [copied, setCopied] = useState(false)
  const { url } = address
  const clipboard = globalThis.navigator?.clipboard
  useEffect(() => setCopied(false), [url, address.open])
  return <div role="group" className="visitor-permissions" aria-label="Public address">
    <ActionControl action="agent.trigger"><button type="button" role="switch" aria-checked={address.open} aria-describedby={id} className="inner-list-row nav-row nav-row-compact" data-open-to-everybody onClick={() => open(!address.open)}>
      <span className="settings-kernel-name">Open to everybody</span><small className="nav-row-count">{address.open ? "On" : "Off"}</small></button></ActionControl>
    <p id={id} className="settings-accounts-note">Anyone with the address can use this agent in a browser, without an account. You pay for the turns, up to a limit each day.</p>
    {address.open ? <p className="settings-accounts-note" data-public-address aria-live="polite">{url
      ? <><span className="visitor-address">{url}</span>{clipboard ? <ActionControl action="agent.trigger"><button type="button" className="button-ghost button-compact" data-action="copy-public-address" onClick={() => { void clipboard.writeText(url).then(() => setCopied(true), error => reportUiError("agent.trigger", error)) }}>{copied ? "Copied" : "Copy"}</button></ActionControl> : null}</>
      : address.changing ? "Getting the address…" : "This machine is not connected to Chariox Cloud, so it has no address to give away."}</p> : null}
  </div>
})

type AddressVisitorsProps = { readonly agent: AgentRef; readonly ask: Ask; readonly access: VisitorPermissions; readonly allow: Allow; readonly publicAddress: RoomBanner["publicAddress"]; readonly openToEverybody: (open: boolean) => void }

/** Who answers the people who use an address, and what those agents may use. On a phone it lies in the address's own sheet. */
export const AddressVisitors = memo(function AddressVisitors({ agent, ask, access, allow, publicAddress, openToEverybody }: AddressVisitorsProps) {
  return <VisitorAccess
    agent={agent}
    ask={ask}
    publicAddress={publicAddress}
    openToEverybody={openToEverybody}
    choices={<VisitorSwitches access={access} allow={allow} />}
  />
})

/** The same beside the address's row. */
export const AddressVisitorsMenu = memo(function AddressVisitorsMenu({ anchor, address, close, ...visitors }: AddressVisitorsProps & { readonly anchor: HTMLElement; readonly address: string; readonly close: () => void }) {
  const panel = useRef<HTMLDivElement>(null)
  useChoiceMenu(anchor, panel, () => { close(); anchor.focus() }, address, "auto", true, true)
  return createPortal(<div ref={panel} className="provider-menu agent-trigger-menu workflow-settings" role="dialog" aria-label={`Visitors of ${address}`} tabIndex={-1}>
    <AddressVisitors {...visitors} />
  </div>, anchor.closest(".shell") ?? anchor.ownerDocument.body)
})

/** the + menu's HTTP and Schedule rows open the Workflows panel's trigger fields beside the menu.
 * The prompt bar sends the requests, as it does for the Notifications row. */
export const AgentTriggerMenu = memo(function AgentTriggerMenu({ kind, anchor, agent, create, ask, close, returnFocus }: { readonly kind: "http" | "schedule"; readonly anchor: HTMLElement; readonly agent: AgentRef; readonly create: (request: Record<string, unknown>) => Promise<void>; /** Any other request to the agent's machine. */ readonly ask: Ask; readonly close: () => void; readonly returnFocus?: HTMLElement | null }) {
  const panel = useRef<HTMLDivElement>(null)
  const compact = useCompact()
  const focusTarget = returnFocus ?? anchor
  const [error, setError] = useState<string | null>(null)
  useEffect(() => { setError(null) }, [kind])
  useChoiceMenu(anchor, panel, () => { close(); focusTarget.focus() }, kind, "beside-bottom", false, false, focusTarget)
  useFastTouchTap(panel, compact, "button:not(:disabled)", ".agent-trigger-menu")
  const fallback = kind === "http"
    ? "Could not start the HTTP trigger on this machine; check that Chariox is up to date and try again."
    : "Could not add the schedule trigger; check your settings and try again."
  // A created trigger closes the form and shows in the agent's stripe; a refusal keeps the form open and explains what to do.
  const add = async (request: Record<string, unknown>) => { await create(request); close() }
  const run = (action: () => Promise<unknown>) => {
    setError(null)
    void Promise.resolve().then(action).catch(cause => {
      reportUiError("agent.trigger", cause)
      setError(plainFailureText(cause, fallback))
    })
  }
  return createPortal(<div ref={panel} className="provider-menu agent-trigger-menu workflow-settings" role="dialog" aria-label={kind === "http" ? "HTTP trigger" : "Schedule trigger"} tabIndex={-1}>
    <PhoneSheet back={close} opener={anchor} deferFocus={compact} />
    {kind === "http"
      ? <HttpTriggerFields run={run} records={<VisitorAccess agent={agent} ask={ask} />} add={choice => add(createAgentHttpTriggerRequest(agent.sessionId, agent.agentId, choice))} />
      : <ScheduleTriggerFields label="Agent schedule" preview={trigger => ask(previewWorkflowScheduleRequest(trigger, null, 3))} run={run} add={(trigger, prompt, overlap, maxRuns) => add(createAgentScheduleTriggerRequest(agent.sessionId, agent.agentId, trigger, prompt, overlap, maxRuns))} />}
    {error ? <p className="agent-trigger-error" role="alert" data-agent-trigger-error>{error}</p> : null}
  </div>, anchor.closest(".shell") ?? anchor.ownerDocument.body)
})
