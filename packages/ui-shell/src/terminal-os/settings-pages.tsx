// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { Fragment, useEffect, useLayoutEffect, useRef, useState, memo, useMemo, useSyncExternalStore, type ComponentProps, type ComponentType, type FormEvent } from "react"
import { clientTokenPlaceholder, parseTerminalPairingLink } from "@chariox/control-plane-none"
import { agentsOfRoom, listedKernels, navigatorOutline, roomsOf, type AgentsState, type KernelId, type KernelsState, type Navigator, type OutlineKernel, type RoomsState } from "@chariox/terminal-domain"
import type { KernelVoice } from "@chariox/terminal-domain/voice"
import type { SettingsSection } from "@chariox/terminal-os-model"
import { ActionControl } from "./action-control.js"
import { AppearancePage } from "./appearance/appearance-page.js"
import { restartKernelThrough } from "./data/restart-kernel-through.js"
import { agentAccessThrough } from "./data/use-agent-access.js"
import type { useArchivedRooms } from "./data/use-archived-rooms.js"
import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { DictationSettings } from "./dictation-settings.js"
import { sortedSettingsSubsections, type SettingsSlotContext } from "./extensions.js"
import { Icon } from "./icon.js"
import { KernelRows } from "./kernel-choices.js"
import { openedSurface } from "./lazy-surfaces.js"
import { LoadingMark } from "./loading-mark.js"
import { KernelRestartButton } from "./kernel-restart-button.js"
import type { KernelSetup, SetupKernel } from "./data/kernel-setup.js"
import { ToolLoadingSettings } from "./tool-loading-settings.js"
import { Overlay } from "./overlay.js"
import { useSelectedMachine } from "./selected-machine.js"
import { ServiceSection } from "./service-section.js"
import { Accounts } from "./settings-accounts.js"
import { SettingsAgentAccess } from "./settings-agent-access.js"
import { ArchivedRooms } from "./settings-archived-rooms.js"
import { SettingsAddresses } from "./settings-addresses.js"
import { AppsSettings } from "./settings-apps.js"
import { SettingsKernelInventory } from "./settings-kernel-inventory.js"
import { KernelProgramSection, type SettingsPrograms } from "./settings-kernel-programs.js"
import type { SettingsRequest, SettingsServices } from "./settings-window.js"
import { SoftwareUpdate } from "./software-update.js"
import { SETTINGS_COMMAND_EVENT, type SettingsCommandEnvelope } from "./ui-actions/settings-commands.js"
import { reportUiError } from "./ui-error.js"
import { useStore } from "./use-store.js"
import "./press-styles.js"
import { withPressStyles } from "./press-ready.js"

type LockProps = ComponentProps<typeof import("./lock-settings.js")["default"]>
type NotificationsProps = ComponentProps<typeof import("./settings-notifications.js")["default"]>
type CallAgentProps = ComponentProps<typeof import("./programs/phone/call-agent-settings.js")["CallAgentSettings"]>
const lockSettingsSurface = openedSurface("lock-settings.load", () => import("./lock-settings.js"), (module, props: LockProps) => <module.default {...props} />, () => <ChunkLoadFailed message="Lock screen settings did not load." />, () => <LoadingMark />)
const notificationsSettingsSurface = openedSurface("settings-notifications.load", withPressStyles(() => import("./settings-notifications.js")), (module, props: NotificationsProps) => <module.default {...props} />, () => <ChunkLoadFailed message="Notification settings did not load." />, () => <LoadingMark />)
const LockSettingsPage = lockSettingsSurface.Surface
const NotificationsSettingsPage = notificationsSettingsSurface.Surface
export function preloadSettingsSubPages(): void {
  void lockSettingsSurface.load().catch(() => { /* preload retried when Lock screen opens */ })
  void notificationsSettingsSurface.load().catch(() => { /* preload retried when Notifications opens */ })
  void import("./programs/slices-window.js").catch(() => { /* preload retried when Slices opens */ })
}
const { Surface: CallAgentSettings } = openedSurface("call-agent-settings.load", withPressStyles(() => import("./programs/phone/call-agent-settings.js")), (module, props: CallAgentProps) => <module.CallAgentSettings {...props} />, () => <ChunkLoadFailed message="Call settings did not load." />)
type PhoneSignInsProps = ComponentProps<typeof import("./phone-sign-ins.js")["PhoneSignIns"]>
const { Surface: PhoneSignIns } = openedSurface("phone-sign-ins.load", withPressStyles(() => import("./phone-sign-ins.js")), (module, props: PhoneSignInsProps) => <module.PhoneSignIns {...props} />, () => <ChunkLoadFailed message="Sign-in by phone did not load." />)

const noopSubscribe = () => () => {}
const emptyKernels: KernelsState = { order: [], byId: {} }
const emptyRooms: RoomsState = {}
const emptyAgents: AgentsState = {}
const getEmptyKernels = () => emptyKernels
const getEmptyRooms = () => emptyRooms
const getEmptyAgents = () => emptyAgents

/** Subscribes to live kernel/room/agent stores only while a settings section needing fresh heartbeatAt or projects is mounted. */
export function useLiveSettingsOutline(navigator: Navigator | undefined, fallback: readonly OutlineKernel[]): readonly OutlineKernel[] {
  const hasStores = Boolean(navigator?.kernels && navigator?.rooms && navigator?.agents)
  const kernels = useSyncExternalStore(hasStores ? navigator!.kernels.subscribe : noopSubscribe, hasStores ? navigator!.kernels.get : getEmptyKernels)
  const rooms = useSyncExternalStore(hasStores ? navigator!.rooms.subscribe : noopSubscribe, hasStores ? navigator!.rooms.get : getEmptyRooms)
  const agents = useSyncExternalStore(hasStores ? navigator!.agents.subscribe : noopSubscribe, hasStores ? navigator!.agents.get : getEmptyAgents)
  return useMemo(() => {
    if (!hasStores) return fallback
    const live = navigatorOutline(kernels, rooms, agents)
    return live.length === 0 && fallback.length > 0 ? fallback : live
  }, [hasStores, kernels, rooms, agents, fallback])
}

const DictationSection = memo(function DictationSection({ services, programs, kernels, shown, dictationRequest, voice, voiceKernel }: {
  readonly services: SettingsServices
  readonly programs: SettingsPrograms
  readonly kernels: readonly OutlineKernel[]
  readonly shown: KernelId | null
  readonly dictationRequest: SettingsRequest | null
  readonly voice: KernelVoice | undefined
  readonly voiceKernel: OutlineKernel | null
}) {
  const callKernelId = (dictationRequest?.kernelId ?? services.dictationKernel ?? shown) as KernelId | null
  const callKernel = kernels.find(kernel => kernel.id === callKernelId) ?? voiceKernel
  const hasRoomStores = Boolean(callKernelId && programs.navigator?.rooms && programs.navigator?.agents)
  const rooms = useSyncExternalStore(hasRoomStores ? programs.navigator.rooms.subscribe : noopSubscribe, hasRoomStores ? programs.navigator.rooms.get : getEmptyRooms)
  const agents = useSyncExternalStore(hasRoomStores ? programs.navigator.agents.subscribe : noopSubscribe, hasRoomStores ? programs.navigator.agents.get : getEmptyAgents)
  const callAgents = useMemo(() => {
    if (hasRoomStores && callKernelId) {
      const liveRooms = roomsOf(rooms, callKernelId).rooms
      if (liveRooms.length > 0) {
        return liveRooms.flatMap(room =>
          agentsOfRoom(agents, callKernelId, room.id).map(agent => ({
            id: agent.id,
            label: room.title ? `${agent.name} · ${room.title}` : agent.name,
          })),
        )
      }
    }
    return callKernel?.projects.flatMap(project =>
      project.rooms.flatMap(entry =>
        entry.agents.map(agent => ({
          id: agent.id,
          label: entry.room.title ? `${agent.name} · ${entry.room.title}` : agent.name,
        })),
      ),
    )
  }, [hasRoomStores, callKernelId, rooms, agents, callKernel])
  return <>
    <DictationSettings key={dictationRequest?.sequence ?? "dictation"} dictation={services.dictation} voice={voice} voiceNavigator={services.voiceNavigator} callNavigator={services.callNavigator} openVault={services.accounts.openVault} microphone={services.microphone} storage={services.storage} principal={services.principal} vaults={services.accounts.registry} kernels={services.kernels} focus={dictationRequest !== null && !dictationRequest.callAgent} />
    {services.callNavigator ? <CallAgentSettings key={dictationRequest?.callAgent ? dictationRequest.sequence : "call-agent"} focus={Boolean(dictationRequest?.callAgent)} navigator={services.callNavigator} kernelId={callKernelId} machineName={callKernel?.name ?? null} openVault={callKernel ? () => services.accounts.openVault(callKernel) : undefined} agents={callAgents} /> : null}
  </>
})

const SettingsSectionPage = memo(function SettingsSectionPage({
  section,
  services,
  programs,
  kernels,
  selectedKernel,
  selectedTargets,
  shown,
  phone,
  PhoneBack,
  onCustomize,
  onOpenMachines,
  onOpenLock,
  updateRequest,
  dictationRequest,
  voice,
  voiceKernel,
  archived,
}: {
  readonly section: SettingsSection
  readonly services: SettingsServices
  readonly programs: SettingsPrograms
  readonly kernels: readonly OutlineKernel[]
  readonly selectedKernel: OutlineKernel | null
  readonly selectedTargets: readonly OutlineKernel[]
  readonly shown: KernelId | null
  readonly phone: boolean
  readonly PhoneBack?: ComponentType<{ readonly onBack: () => void }> | undefined
  readonly onCustomize: () => void
  readonly onOpenMachines?: (() => void) | undefined
  readonly onOpenLock: () => void
  readonly updateRequest: SettingsRequest | null
  readonly dictationRequest: SettingsRequest | null
  readonly voice: KernelVoice | undefined
  readonly voiceKernel: OutlineKernel | null
  readonly archived: ReturnType<typeof useArchivedRooms>
}) {
  if (section === "appearance") return <AppearancePage services={services} onCustomize={onCustomize} phone={phone} PhoneBack={PhoneBack} />
  if (section === "notification-settings") return <NotificationsSettingsPage navigator={programs.navigator} kernels={kernels} storage={services.storage} principal={services.principal} />
  if (section === "machines") return <Machines services={services} navigator={programs.navigator} phone={phone} updateKernelId={updateRequest?.kernelId ?? null} onOpenLock={onOpenLock} />
  if (section === "updates") return <SoftwareUpdate updates={services.updates} renderOutdatedUpgrade={services.renderOutdatedUpgrade} onOpenMachines={onOpenMachines} />
  if (section === "lock" && services.accounts.navigator) {
    return <LockSettingsPage key={shown} navigator={services.accounts.navigator} kernels={selectedTargets} storage={services.storage} principal={services.principal} />
  }
  if (section === "apps") return <AppsSettings kernels={services.kernels} host={services.roomBrowser} navigator={programs.navigator} openApp={programs.openApp} onUninstallApp={services.onUninstallApp} />
  if (section === "accounts") return <Accounts services={services.accounts} kernels={kernels} kernel={selectedKernel} />
  if (section === "extensions" || section === "skills" || section === "slices") return <KernelProgramSection program={section} title={section === "skills" ? "Skills" : section === "slices" ? "Slices" : "Extensions"} programs={programs} kernelId={shown} />
  if (section === "archived") return <ArchivedRooms archived={archived} />
  if (section === "addresses") return <SettingsAddresses navigator={programs.navigator} kernelId={shown} />
  return <DictationSection services={services} programs={programs} kernels={kernels} shown={shown} dictationRequest={dictationRequest} voice={voice} voiceKernel={voiceKernel} />
})

export default SettingsSectionPage

const unpaired = (setup: SetupKernel | undefined) => setup !== undefined && setup.status.state !== "paired"

const Machines = memo(function Machines({ services, navigator, phone, updateKernelId, onOpenLock }: { readonly onOpenLock: () => void; readonly services: SettingsServices; readonly navigator: Navigator; readonly phone: boolean; readonly updateKernelId: KernelId | null }) {
  const selected = useSelectedMachine().kernel
  const restartKernel = useMemo(() => services.restartKernel ?? restartKernelThrough(navigator), [services.restartKernel, navigator])
  const agentAccess = useMemo(() => services.agentAccess ?? agentAccessThrough(navigator), [services.agentAccess, navigator])
  const { machineEnrollment } = services
  const kernels = useLiveSettingsOutline(navigator, services.kernels)
  const linked = kernels.filter(kernel => !kernel.shared)
  const ordered = listedKernels(linked)
  const kernelSetup = machineEnrollment?.kind === "pairing" ? machineEnrollment.setup : undefined
  const updateTarget = updateKernelId ? kernels.find(kernel => kernel.id === updateKernelId) ?? null : null
  const [addingMachine, setAddingMachine] = useState(false)
  const root = useRef<HTMLDivElement>(null)
  const closeEnrollment = () => setAddingMachine(false)
  const now = Date.now()
  // Listening from the commit on: an agent's Add this machine that opened Settings sends its command as soon as this section is on the page.
  // Pairing is this shell's; a contributed enrollment (beforeList) answers the command itself.
  useLayoutEffect(() => {
    const host = root.current?.closest<HTMLElement>("[data-settings-window]") ?? root.current
    if (!host || !kernelSetup) return
    const listener = (event: Event) => {
      const envelope = (event as CustomEvent<SettingsCommandEnvelope>).detail
      if (envelope.command.kind !== "addMachine") return
      envelope.handled = true
      setAddingMachine(envelope.command.open)
      envelope.detail = { open: envelope.command.open }
    }
    host.addEventListener(SETTINGS_COMMAND_EVENT, listener)
    return () => host.removeEventListener(SETTINGS_COMMAND_EVENT, listener)
  })
  const beforeList = sortedSettingsSubsections(services.extensions, "machines", "before-list")
  const afterList = sortedSettingsSubsections(services.extensions, "machines", "after-list")
  const hasContributedEmptyState = linked.length === 0 && beforeList.some(item => item.providesEnrollment)
  const slotContext: SettingsSlotContext = {
    kernels: linked,
    orderedKernels: ordered,
    selectedKernel: selected,
    compact: phone,
    now,
    accountRegistry: services.accounts.registry,
    reportError: reportUiError,
  }
  return (
    <div ref={root} className="settings-window">
      <h3 className="settings-window-section" data-owner-view-row>Machines</h3>
      {updateKernelId !== null ? (
        <div className="settings-machine-update-guide" role="region" aria-label="Software update" data-machine-update-guide={updateKernelId}>
          <div className="settings-machine-update-copy">
            <strong>Update Chariox on {updateTarget?.name ?? "this machine"}</strong>
            <small>Install the latest Chariox release on {updateTarget?.name ?? "this machine"}, then restart Chariox to open Apps.</small>
          </div>
          <div className="settings-machine-update-actions">
            <a className="button-inverted" href="https://github.com/charioxai/chariox/releases/latest" target="_blank" rel="noreferrer" data-action="download-machine-update">Download update</a>
            {updateTarget && restartKernel ? <KernelRestartButton kernel={updateTarget} restart={restartKernel} /> : null}
          </div>
        </div>
      ) : null}
      {beforeList.map(item => <Fragment key={item.id}>{item.render(slotContext)}</Fragment>)}
      {kernelSetup && <ActionControl action="settings.add_machine"><button type="button" className="nav-row nav-row-primary" data-action="add-this-machine" onClick={() => setAddingMachine(true)}><Icon name="plus" /><span>Add this machine</span></button></ActionControl>}
      {addingMachine && kernelSetup && <Overlay label="Add this machine" className="app-popup" layer="app-popup-layer" deferFocus={phone ? "after-transition" : false} onClose={closeEnrollment}>
        <div className="app-popup-body">
          <AddKernel setup={kernelSetup} onAdded={closeEnrollment} onCancel={closeEnrollment} />
        </div>
      </Overlay>}
      {!hasContributedEmptyState ? (
        <div className="settings-kernels" aria-label="Machines">
          {kernelSetup ? <SetupRows kernels={ordered} all={linked} setup={kernelSetup} restart={restartKernel} /> : <SettingsKernelInventory kernels={linked} localKernelId={services.localKernelId} remove={services.forgetKernel} watchRemovals={services.watchKernelRemovals} undo={services.undoKernelRemoval} restart={restartKernel} />}
        </div>
      ) : null}
      {phone ? <PhoneSignIns navigator={navigator} kernels={linked} onOpenLock={onOpenLock} /> : null}
      {agentAccess ? <ServiceSection label="External agent access"><SettingsAgentAccess kernels={linked} access={agentAccess} /></ServiceSection> : null}
      {services.toolLoading ? <ToolLoadingSettings key={selected?.id} service={services.toolLoading} kernels={ordered} /> : null}
      {afterList.map(item => <Fragment key={item.id}>{item.render(slotContext)}</Fragment>)}
    </div>
  )
})

const SetupRows = memo(function SetupRows({ kernels, all, setup, restart }: { readonly kernels: readonly OutlineKernel[]; readonly all: readonly OutlineKernel[]; readonly setup: KernelSetup; readonly restart?: ((id: KernelId) => Promise<void>) | undefined }) {
  const added = useStore(setup.kernels)
  const anchor = useRef<HTMLDivElement>(null)
  useEffect(() => { for (const entry of added) if (entry.status.state === "waiting" || entry.status.state === "refused") reportUiError("kernel-setup.pairing", entry.status.reason) }, [added])
  const remove = (kernelId: string) => { const result = setup.remove(kernelId); if (!result.saved) reportUiError("kernel-setup.remove", result.reason) }
  useEffect(() => {
    const host = anchor.current?.closest<HTMLElement>("[data-settings-window]") ?? anchor.current
    if (!host) return
    const listener = (event: Event) => {
      const envelope = (event as CustomEvent<SettingsCommandEnvelope>).detail
      if (envelope.command.kind !== "kernel" || envelope.command.action !== "remove" || !envelope.command.kernelId) return
      const kernelId = envelope.command.kernelId
      const match = added.find(entry => entry.kernelId === kernelId)
      if (!match) return
      envelope.handled = true
      remove(match.kernelId)
      envelope.detail = { action: "remove", machine: match.name }
    }
    host.addEventListener(SETTINGS_COMMAND_EVENT, listener)
    return () => host.removeEventListener(SETTINGS_COMMAND_EVENT, listener)
  })
  return (
    <>
      <div ref={anchor} hidden />
      <KernelRows kernels={kernels} {...(restart ? { restart } : {})} forget={async id => { const result = setup.remove(id); if (!result.saved) throw new Error(result.reason) }} />
      {added.filter(entry => unpaired(entry) || !all.some(kernel => kernel.id === entry.kernelId)).map(entry => {
        return (
          <div key={entry.kernelId} className="nav-row-action settings-kernel" data-settings-kernel={entry.kernelId} data-pairing={entry.status.state}>
            <div className="inner-list-row status-row">
              <Icon name="desktop" />
              <span className="settings-kernel-name">{entry.name}</span>
              <small className="nav-row-count">{pairingLabel(entry)}</small>
            </div>
            <ActionControl action="settings.kernel"><button type="button" className="nav-row-trailing-action" data-action="remove-kernel" aria-label={`Remove ${entry.name}`} title={`Remove ${entry.name}`} onClick={() => remove(entry.kernelId)}><Icon name="trash" /></button></ActionControl>
          </div>
        )
      })}
    </>
  )
})

function pairingLabel(entry: SetupKernel): string {
  switch (entry.status.state) {
    case "pairing": return "Pairing…"
    case "waiting": return "Connecting…"
    case "refused": return ""
    case "paired": return "Connecting…"
  }
}

const AddKernel = memo(function AddKernel({ setup, onAdded, onCancel }: { readonly setup: KernelSetup; readonly onAdded: () => void; readonly onCancel: () => void }) {
  const [link, setLink] = useState("")
  const [clientToken, setClientToken] = useState("")
  const parsed = parseTerminalPairingLink(link)
  const addable = parsed.ok && (parsed.link.relayToken !== clientTokenPlaceholder || clientToken.trim() !== "")
  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (!addable) return
    const added = setup.add(link, clientToken)
    if (added.saved) onAdded()
    else reportUiError("kernel-setup.add", added.reason)
  }
  return (
    <form className="settings-add-kernel" aria-label="Pair machine" onSubmit={submit}>
      <div className="room-setup-list">
        <div className="room-setup-row">
          <Icon name="popout" />
          <label className="room-setup-label" htmlFor="pairing-link">Terminal pairing link</label>
          <textarea id="pairing-link" className="ui-textarea" data-autofocus value={link} onChange={event => setLink(event.target.value)} rows={3} spellCheck={false} placeholder="Paste the pairing link the machine created (chariox-terminal-pair-v1.…)" />
        </div>
        <div className="room-setup-row">
          <Icon name="vault" />
          <label className="room-setup-label" htmlFor="relay-client-token">Relay client token<small>(scoped relays only)</small></label>
          <input id="relay-client-token" className="ui-input" type="password" autoComplete="off" value={clientToken} onChange={event => setClientToken(event.target.value)} />
        </div>
      </div>
      <footer className="dialog-actions">
        <ActionControl action="settings.add_machine"><button type="button" className="button-secondary" onClick={onCancel}>Cancel</button></ActionControl>
        <ActionControl action="settings.add_machine"><button type="submit" className="button-inverted" disabled={!addable}><Icon name="plus" /><span>Add machine</span></button></ActionControl>
      </footer>
    </form>
  )
})
