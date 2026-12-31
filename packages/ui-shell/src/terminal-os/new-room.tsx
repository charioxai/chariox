// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The New Room popup ("Room setup"): the rows of the prototype, with the choices the classic create
// dialog offers for each. It opens in its final layout, filled from what the Navigator already knows of
// the kernel (read when the client started, or remembered from the last page). A row whose data has not
// arrived yet shows a placeholder of its final size. Create sends exactly what the rows show selected.
import { MachineContributionsContext } from "./machine-contributions.js"
import { PhoneSheet } from "./phone-sheet.js"
import type { PreparedProject, MachineSetupActions } from "./machine-contributions.js"
import { useStillLoading } from "./loading-patience.js"
import { reportUiError } from "./ui-error.js"
import { KernelStatusOf, useKernelRoster } from "./kernel-status.js"
import { newRoomKernelConnected, newRoomMachineChoices } from "./data/new-room-machines.js"
import { createPortal } from "react-dom"
import { memo, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react"
import { createWorktreeValue, defaultAgentName, defaultKernel, existingWorktreeValue, formatServiceTierLabel, kernelEntrySupportsServiceTier, providerCatalogBackendOptions, listedKernelIds, readNewRoomPicks, roomsOf, type KernelRooms, type LaunchWorktrees, launchOf, resolveNewRoom, type Collaborator, type CollaborationLevel, type ClientStorage, type KernelId, type Navigator, type NewRoomOptions, type NewRoomPicks, type NewRoomSlice, type NewRoomRow, type NewRoomRowKey } from "@chariox/terminal-domain"
import { repairMachineSlicesRequest } from "@chariox/terminal-domain/slices"

import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { KeepMachineQuestion } from "./machines/keep-machine-question.js"
import { Overlay } from "./overlay.js"
import { ProviderIcon } from "./provider-icon.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { useProviderRegistry } from "./use-provider-registry.js"
import { listedRoomSelection, pickNewRoomOption } from "./new-room-selection.js"
import { validateRoomAlias, type NewRoomRowError } from "./new-room-validation.js"
import { useSelectedMachine } from "./selected-machine.js"
import { useWorkspaceDirectories } from "./use-workspace-directories.js"
import "./press-styles.js"

/** The Machine row's choice for setting up a new machine: it opens the new-machine sheet, the same one the prompt bar's machine chip opens. */
const newManagedMachine = "new-managed-machine"
const baseName = (path: string) => path.replace(/\/+$/, "").split("/").filter(Boolean).at(-1) ?? path
/** One entry of a setup row's menu; a disabled one is shown and explained by `detail` but cannot be chosen. */
interface ChoiceOption { readonly value: string; readonly label: string; readonly icon?: string; readonly disabled?: boolean; readonly detail?: string }
const rowIcons: Readonly<Record<NewRoomRowKey, string>> = {
  machine: "desktop", project: "folder", provider: "bolt", account: "agent", model: "grid", variant: "settings", serviceTier: "bolt", mode: "workflow",
  permission: "vault", alias: "room", agentName: "agent", workspace: "folder", worktree: "history", publish: "rocket", slice: "slices", collaborations: "people",
}

const subscribeNever = () => () => {}
const emptyKernelRooms: KernelRooms = { phase: { state: "loading" }, projects: [], rooms: [] }

/** The choices a person made, so a refused create can bring them back. */
export interface NewRoomDraft { readonly kernel: KernelId; readonly picks: NewRoomPicks; readonly alias: string; readonly agentName: string; readonly directory?: string }
export interface NewRoomRetry extends NewRoomDraft {
  readonly preparation?: { readonly requested: NewRoomOptions; readonly ready: NewRoomOptions }
  readonly refusal?: NewRoomRowError
  readonly sliceRepairNeeded?: boolean
}

export const NewRoom = memo(function NewRoom({ navigator, storage, principal, preferred, chooseMachine, initialPicks, restored, begin, close, openAccounts, openMachines, setupActions, autoCreate = false, landed, initialNames }: {readonly initialNames?: { readonly alias: string; readonly agentName: string };  readonly setupActions?: MachineSetupActions; readonly autoCreate?: boolean; /** The Project a Cloud machine launch carried to its kernel, which that kernel confirmed. */ readonly landed?: PreparedProject; readonly navigator: Navigator; readonly storage: ClientStorage; readonly principal: string; readonly preferred: KernelId | null; /** The machine the dialog shows is the prompt bar's too: it follows every change made here. */ readonly chooseMachine?: (kernel: KernelId) => void; readonly initialPicks?: NewRoomPicks; readonly restored: NewRoomRetry | null; readonly begin: (kernel: KernelId, options: NewRoomOptions, projectName: string | null, draft: NewRoomDraft) => void; readonly close: () => void; readonly openAccounts: (kernel: KernelId) => void; readonly openMachines?: (() => void) | undefined }) {
  const compact = useCompact()
  const setupDescription = useContext(MachineContributionsContext)?.setupDescription
  const kernels = useKernelRoster(navigator.kernels)
  const directoryState = useSyncExternalStore(navigator.directoryPhase.subscribe, () => navigator.directoryPhase.get().state)
  const directory = useMemo(() => ({ state: directoryState }), [directoryState])
  const providerRegistry = useProviderRegistry()
  const remembered = useMemo(() => readNewRoomPicks(storage, principal), [storage, principal])
  // The prompt bar's New Room machine is the Room's machine: the dialog opens on it, a refused draft included (row 283).
  // Without a machine of its own the dialog opens on the selected machine.
  const selectedKernelId = useSelectedMachine().kernel?.id ?? null
  const openedOn = preferred ?? restored?.kernel ?? selectedKernelId
  const [pickedKernel, setPickedKernel] = useState<string | null>(openedOn)
  // The machines and kernels on offer are the ones that answer or are being reached; the rest stay in Settings.
  const answering = listedKernelIds(kernels)
  // A machine being set up from this kernel keeps it as its source even if the kernel drops for a moment.
  const offered = answering
  const choices = directory.state === "ready" || kernels.order.length > 0 ? offered.map(id => ({ id, name: kernels.byId[id]?.name ?? id, machineId: kernels.byId[id]?.machineId, machineName: kernels.byId[id]?.machineName })) : []
  const [alias, setAlias] = useState(restored?.alias ?? initialNames?.alias ?? "")
  const [sliceRepairing, setSliceRepairing] = useState(false)
  const [sliceRepairCleared, setSliceRepairCleared] = useState(false)
  const [sliceRepairError, setSliceRepairError] = useState<string | null>(null)
  const mountedRef = useRef(true)
  useEffect(() => {
    mountedRef.current = true
    return () => { mountedRef.current = false }
  }, [])
  const [agentName, setAgentName] = useState(restored?.agentName ?? initialNames?.agentName ?? "")
  const [savedPicks, setPicks] = useState<NewRoomPicks>(restored && restored.kernel === openedOn ? restored.picks : { ...(openedOn === null || openedOn === remembered.on ? remembered.picks : {}), ...initialPicks })
  const [refusal, setRefusal] = useState<NewRoomRowError | null>(restored?.refusal ?? null)
  useEffect(() => { setRefusal(restored?.refusal ?? null) }, [restored])
  const clearRefusalFor = (key: NewRoomRowKey) => {
    setRefusal(current => {
      if (!current) return null
      if (current.row === key) return null
      // Switching machine, project or workspace invalidates workspace/alias/worktree refusals tied to the prior scope.
      if (key === "machine") return null
      if ((key === "workspace" || key === "project") && (current.row === "alias" || current.row === "workspace" || current.row === "worktree")) return null
      return current
    })
  }
  const [leavingMachine, setLeavingMachine] = useState<string | null>(null)
  const [confirmSavedRetry, setConfirmSavedRetry] = useState<string | null>(null)
  const [pendingCreate, setPendingCreate] = useState<(() => void) | null>(null)
  const closeDialog = () => {
    const unfinished = setupActions?.unfinishedMachine?.() ?? null
    if (unfinished) { setPendingCreate(null); setLeavingMachine(unfinished) }
    else close()
  }
  const [editor, setEditor] = useState<{ readonly key: "alias" | "agentName" | "workspace"; readonly value: string } | null>(null)
  const cancelledEditor = useRef(false)
  const selection = directory.state === "ready" ? listedRoomSelection({ kernel: pickedKernel as KernelId | null, picks: savedPicks }, offered, preferred ?? selectedKernelId, null) : { kernel: pickedKernel, picks: savedPicks }
  const typedPicks = editor?.key === "workspace" ? { ...selection.picks, workspace: editor.value.trim(), worktree: undefined, slice: selection.picks.slice?.startsWith("existing:") ? undefined : selection.picks.slice } : selection.picks
  // A Room that starts on a copy works in one of the ticked Projects, in one of the folders that Project brings.
  const picks = typedPicks
  const currentAlias = editor?.key === "alias" ? editor.value.trim() : alias
  const currentAgentName = editor?.key === "agentName" ? editor.value.trim() : agentName
  const [people, setPeople] = useState<readonly Collaborator[]>([])
  const [person, setPerson] = useState<Collaborator | null>(null)
  const [peopleRead, setPeopleRead] = useState(false)
  const commitEditor = (edit: NonNullable<typeof editor>, dismiss = true) => {
    if (edit.key === "alias") setAlias(edit.value.trim())
    else if (edit.key === "agentName") setAgentName(edit.value.trim())
    else setPicks(current => ({ ...current, workspace: edit.value.trim(), worktree: undefined, slice: current.slice?.startsWith("existing:") ? undefined : current.slice }))
    setEditor(null)
    if (dismiss) setChoice(null)
  }
  const [slices, setSlices] = useState<{ readonly kernel: string; readonly rows: readonly NewRoomSlice[] } | null>(null)
  const [choice, setChoice] = useState<{ readonly key: NewRoomRowKey; readonly trigger: HTMLElement } | null>(null)
  const menu = useRef<HTMLDivElement>(null)
  const kernel: string = selection.kernel ?? defaultKernel(kernels) ?? choices[0]?.id ?? ""
  // Once discovered, the default is a choice too: a later heartbeat must not retarget an open form.
  useLayoutEffect(() => {
    if (directory.state === "ready" && pickedKernel !== selection.kernel) { setPickedKernel(selection.kernel); setPicks(selection.picks) }
  }, [pickedKernel, directory.state, selection.kernel, selection.picks])
  useEffect(() => { if (selection.kernel !== null) chooseMachine?.(selection.kernel as KernelId) }, [selection.kernel, chooseMachine])
  // Each kernel shows as its own machine: the second kernel of a computer is "<name>-2", not a part of the first.
  const machineOf = (item: typeof choices[number]) => item.id
  const selectedMachine = choices.find(item => item.id === kernel)
  const machine = selectedMachine ? machineOf(selectedMachine) : ""
  // A kernel that needs an update is shown beside the others, in the directory's order, but cannot be chosen.
  const machines = newRoomMachineChoices(kernels, offered)
  const pendingMachine = setupActions?.pendingMachine ?? null
  const machineChoices: readonly ChoiceOption[] = [...machines, ...(setupActions ? [{ value: newManagedMachine, label: "New managed machine…", icon: "plus", ...(setupActions.openSheet !== undefined ? { detail: pendingMachine ? "Change the new machine settings" : setupDescription } : { disabled: true, detail: "No managed machines or saved images are available right now" }) }] : [])]
  const focusMachine = machines.length > 1 || machines.some(item => item.disabled) || setupActions !== undefined
  // Until the directory answers, the choices are only remembered names; the chooser offers kernels the directory lists.
  const kernelName = pendingMachine ? `New machine: ${pendingMachine.label}` : choices.find(choice => choice.id === kernel)?.name ?? ""
  const present = kernels.byId[kernel]
  const displayKernel = kernel || (kernels.order[0] ?? "")
  const noMachine = directory.state === "ready" && kernels.order.length === 0 && !pendingMachine
  const kernelConnected = newRoomKernelConnected(kernels, kernel)
  const [retrySeq, setRetrySeq] = useState(0)
  useEffect(() => { if (kernel) navigator.warmLaunch(kernel as KernelId, undefined, undefined, { force: true }) }, [navigator, kernel, retrySeq])
  const listedLaunch = useSyncExternalStore(
    navigator.launch.subscribe,
    () => launchOf(navigator.launch.get(), displayKernel as KernelId),
  )
  const kernelRooms = useSyncExternalStore(
    navigator.rooms ? navigator.rooms.subscribe : subscribeNever,
    () => navigator.rooms && kernel ? roomsOf(navigator.rooms.get(), kernel as KernelId) : emptyKernelRooms,
  )
  // The Room list this page read may predate the Project the launch brought: the kernel confirmed it, so the Room goes into it and not into a second Project for its folder.
  const launch = landed && landed.kernelId === kernel && listedLaunch.projects && !listedLaunch.projects.some(item => item.id === landed.projectId)
    ? { ...listedLaunch, projects: [...listedLaunch.projects, { id: landed.projectId, name: landed.projectName, kind: "named", status: "active", workspace_id: landed.workspacePath }] }
    : listedLaunch
  const project = picks.project?.startsWith("existing:") ? launch.projects?.find(item => item.id === picks.project!.slice("existing:".length)) : null
  const workspace = picks.workspace?.trim() || project?.workspace_id || launch.target?.workspace_id || null
  // The kernel names a Room that is given no name after its workspace and the Rooms already in it; the row shows the name it will give.
  const [autoName, setAutoName] = useState<{ readonly kernel: string; readonly workspace: string; readonly alias: string } | null>(null)
  useEffect(() => {
    if (!kernel || !workspace) return
    let current = true
    void navigator.prompts.roomName(kernel as KernelId, workspace).then(alias => { if (current) setAutoName({ kernel, workspace, alias }) }, error => reportUiError("new-room.room-name", error))
    return () => { current = false }
  }, [navigator, kernel, workspace])
  const autoAlias = autoName?.kernel === kernel && autoName.workspace === workspace ? autoName.alias : (workspace ? launch.roomNames?.[workspace] ?? null : null)
  const differentWorkspace = !!workspace && workspace !== launch.target?.workspace_id && workspace !== launch.target?.directory
  const workspacePath = picks.workspace ?? (differentWorkspace ? workspace : launch.target?.directory) ?? ""
  const editingWorkspace = editor?.key === "workspace"
  const workspaceNeedsCheck = picks.workspace !== undefined && !!workspacePath.trim() && differentWorkspace
  const directoryPath = editingWorkspace ? editor.value : workspacePath
  const { directories, status: directoryStatus, clear: clearDirectories } = useWorkspaceDirectories(navigator, kernel, directoryPath, editingWorkspace || workspaceNeedsCheck, "new-room.directories")
  const [otherTrees, setOtherTrees] = useState<{ readonly kernel: string; readonly workspace: string; readonly value: LaunchWorktrees | null} | null>(null)
  useEffect(() => {
    if (!differentWorkspace || !workspace || (workspaceNeedsCheck && (directoryStatus?.kernel !== kernel || directoryStatus.path !== picks.workspace || !directoryStatus.exists))) return
    let current = true
    setOtherTrees(null)
    void navigator.prompts.worktrees(kernel as KernelId, workspace).then(({ list, empty }) => {
      if (current) setOtherTrees({ kernel, workspace, value: { workspaceId: workspace, empty, list: list.map(tree => ({ path: tree.path, branch: tree.branch ?? null, label: tree.branch ?? null, current: tree.path === workspace })) } })
    }, error => { if (!current) return; reportUiError("new-room.worktrees", error); setOtherTrees({ kernel, workspace, value: null }) })
    return () => { current = false }
  }, [navigator, kernel, workspace, differentWorkspace, picks.workspace, directoryStatus])
  const checkedWorkspace = directoryStatus?.kernel === kernel && directoryStatus.path === picks.workspace
  const trees = differentWorkspace ? checkedWorkspace && !directoryStatus.exists ? { workspaceId: workspace!, list: [], empty: false } : otherTrees?.kernel === kernel && otherTrees.workspace === workspace ? otherTrees.value : null : launch.worktrees
  const form = useMemo(() => {
    void providerRegistry
    return resolveNewRoom({ kernelId: kernel as KernelId, kernelName, launch: { ...launch, worktrees: trees }, alias: currentAlias, agentName: currentAgentName, autoAlias, picks, slices: slices?.kernel === kernel ? slices.rows : [], supportsServiceTier: kernelEntrySupportsServiceTier(present), now: Date.now() })
  }, [launch, kernel, kernelName, present, remembered, currentAlias, currentAgentName, autoAlias, picks, workspace, trees, differentWorkspace, slices, providerRegistry])
  const loading = useStillLoading(directory.state === "ready" && kernel !== "" && form.rows.some(row => row.display === null && row.key !== "alias" && row.key !== "agentName"), `${kernel}:${retrySeq}`)
  const retryCatalog = () => {
    if (!kernel) return
    navigator.reconnectKernel(kernel as KernelId)
    navigator.warmLaunch(kernel as KernelId, undefined, undefined, { force: true })
    setRetrySeq(n => n + 1)
  }
  const selectedProvider = form.rows.find(row => row.key === "provider")?.value
  const needsProvider = launch.catalog !== null && providerCatalogBackendOptions(launch.catalog.catalog).length === 0
  const setupAccounts = () => { close(); openAccounts(kernel as KernelId) }
  const accountRow = form.rows.find(row => row.key === "account")
  const selectedAccount = picks.account && accountRow && accountRow.options.length > 0 ? accountRow.value : undefined
  useEffect(() => {
    if (selectedProvider && selectedAccount) navigator.warmLaunch(kernel as KernelId, { provider: selectedProvider, account: selectedAccount })
  }, [navigator, kernel, selectedProvider, selectedAccount])
  const aliasError = useMemo(() => validateRoomAlias(currentAlias, kernelRooms.rooms, workspace), [currentAlias, kernelRooms.rooms, workspace])
  const rowErrorOf = (key: NewRoomRowKey): string | null => {
    if (key === "alias" && aliasError) return aliasError
    return refusal?.row === key ? refusal.message : null
  }
  const errorIdPrefix = useId()
  // Provider setup uses Accounts on this kernel; Create still waits for a usable catalog unless a new managed machine is configured (and no other managed machine launch is already in flight).
  const waiting = aliasError !== null || (pendingMachine
    ? setupActions?.busy === true
    : kernel === "" || !kernelConnected || (differentWorkspace && trees === null) || !form.create.ready
      || (workspaceNeedsCheck && (directoryStatus?.kernel !== kernel || directoryStatus.path !== workspacePath)))
  const unreadyId = useId()
  const unreadyReason = !pendingMachine && launch.catalog !== null && !loading && kernel !== "" && kernelConnected && !form.create.ready ? form.create.reason : null
  const create = () => {
    if (waiting) return
    if (pendingMachine && setupActions?.beginMachineRoom) {
      const ready = form.create.ready ? form.create : null
      setupActions.beginMachineRoom(pendingMachine, {
        kernel: (kernel || null) as KernelId | null,
        alias: currentAlias,
        agentName: currentAgentName,
        picks,
        projectName: ready?.projectName ?? null,
        agentPreview: {
          provider: ready?.options.provider ?? picks.provider ?? "",
          model: ready?.options.model ?? picks.model ?? "",
          effort: ready?.options.effort ?? picks.variant ?? "",
          mode: ready?.options.mode ?? picks.mode ?? "build",
          permission: ready?.options.permission ?? picks.permission ?? "yolo",
        },
      })
      return
    }
    if (!form.create.ready) return
    const { options, projectName } = form.create
    const startExisting = () => begin(kernel as KernelId, options, projectName, { kernel: kernel as KernelId, picks, alias: currentAlias, agentName: currentAgentName, directory: workspacePath })
    const ambiguousSaved = setupActions?.ambiguousSavedImages?.find(entry => entry.kernelId === kernel) ?? null
    const startAfterUnfinished = () => {
      if (ambiguousSaved) {
        // Confirmation authorizes one attempt; the safeguard stays attached to this draft until Room creation succeeds.
        setPendingCreate(() => startExisting)
        setConfirmSavedRetry(ambiguousSaved.name)
        return
      }
      startExisting()
    }
    const unfinished = setupActions?.unfinishedMachine?.() ?? null
    if (unfinished) { setPendingCreate(() => startAfterUnfinished); setLeavingMachine(unfinished); return }
    startAfterUnfinished()
  }
  const repairChoiceSnapshot = JSON.stringify({
    kernel,
    pendingMachine: pendingMachine?.label ?? null,
    alias: currentAlias,
    agentName: currentAgentName,
    folder: directoryPath.trim(),
    picks,
  })
  const latestCreateRef = useRef({ create, snapshot: repairChoiceSnapshot })
  latestCreateRef.current = { create, snapshot: repairChoiceSnapshot }
  // A Room that follows a Cloud machine launch opens by itself as soon as the new machine can create it.
  const autoCreated = useRef(false)
  useEffect(() => { if (autoCreate && !waiting && !autoCreated.current) { autoCreated.current = true; create() } })
  const workspaceOptions = [...new Set(directories.filter(Boolean))].map(path => ({ value: path, label: path }))
  if (directoryStatus?.kernel === kernel && directoryStatus.path === directoryPath && !directoryStatus.exists && directoryPath.trim()) workspaceOptions.push({ value: "create-directory", label: `Create directory: ${directoryPath.trim()}` })
  const setupRows = form.rows
    .filter(row => row.key !== "collaborations" || navigator.prompts.canInviteByLink)
    .map(row => row.key === "collaborations" ? { ...row, options: people.map(person => ({ value: person.userId, label: person.name })) } : row.key === "workspace" && row.display !== null ? { ...row, options: workspaceOptions, value: workspacePath.trim() } : row)
  const choiceRow = choice ? setupRows.find(row => row.key === choice.key) : null
  const choiceOptions: readonly ChoiceOption[] = choice?.key === "machine" ? machineChoices : choice?.key === "collaborations" && person ? ["Private", "Transparent", "Full"].map(level => ({ value: level.toLowerCase(), label: level })) : choiceRow?.options ?? []
  useEffect(() => {
    if (choice?.key !== "slice" && !picks.slice?.startsWith("existing:")) return
    if (!kernel) return
    let current = true
    void navigator.prompts.roomSlices(kernel as KernelId).then(rows => { if (current) setSlices({ kernel, rows }) }, error => { if (current) reportUiError("new-room.slices", error) })
    return () => { current = false }
  }, [navigator, kernel, choice?.key, picks.slice])
  useEffect(() => {
    if (choice?.key !== "collaborations" || !navigator.prompts.canInviteByLink) return
    let current = true
    void navigator.prompts.collaborators().then(rows => { if (current) { setPeople(rows); setPeopleRead(true) } }, error => { if (current) { setPeople([]); setPeopleRead(true); reportUiError("new-room.collaborators", error) } })
    return () => { current = false }
  }, [navigator, choice?.key])
  const dismissChoice = () => { if (editor) commitEditor(editor); choice?.trigger.focus(); setChoice(null); setPerson(null) }
  const backChoice = () => { if (person && menu.current?.hasAttribute("data-phone-sheet")) setPerson(null); else dismissChoice() }
  useChoiceMenu(choice ? choice.trigger : null, menu, backChoice, choiceOptions.length, "auto", !editingWorkspace)
  useFastTouchTap(menu, compact && choice !== null && !editingWorkspace, 'button[role="menuitemradio"]:not(:disabled), button[role="menuitem"]:not(:disabled)', ".agent-option-submenu, .agent-option-choices")
  const selectChoice = (value: string) => {
    if (!choice) return
    clearRefusalFor(choice.key)
    if (choice.key === "collaborations") {
      if (!person) { setPerson(people.find(person => person.userId === value) ?? null); return }
      const previous = picks.collaborators ?? []
      setPicks({ ...picks, collaborators: [...previous.filter(item => item.userId !== person.userId), { ...person, level: value as CollaborationLevel }] })
    }
    else if (choice.key === "machine" && value === newManagedMachine) { setChoice(null); setupActions?.openSheet?.({ kernel: (kernel || null) as KernelId | null, projectId: picks.project?.startsWith("existing:") ? picks.project.slice("existing:".length) : null, alias: currentAlias, agentName: currentAgentName, picks }) }
    else if (choice.key === "machine") {
      setupActions?.clearPendingMachine?.()
      const nextKernel = choices.find(item => machineOf(item) === value)?.id
      if (nextKernel) { navigator.reconnectKernel(nextKernel as KernelId); setPickedKernel(nextKernel); setPicks({}); clearDirectories() }
    }
    else if (choice.key === "workspace") { cancelledEditor.current = true; setPicks({ ...picks, workspace: value === "create-directory" ? directoryPath.trim() : value, worktree: undefined, slice: picks.slice?.startsWith("existing:") ? undefined : picks.slice }); setEditor(null) }
    else if (choice.key === "project") { setPicks(pickNewRoomOption(picks, choice.key, value, choiceRow?.value)); setEditor(null) }
    else setPicks(pickNewRoomOption(picks, choice.key, value, choiceRow?.value))
    choice.trigger.focus(); setChoice(null); setPerson(null)
  }
  const openAddMachine = () => {
    const doc = menu.current?.ownerDocument ?? (typeof document !== "undefined" ? document : null)
    const alreadyOpenButton = doc?.querySelector<HTMLButtonElement>("[data-settings-window] [data-action='add-this-machine']") ?? null
    close()
    openMachines?.()
    if (alreadyOpenButton && alreadyOpenButton.isConnected) {
      const view = doc?.defaultView
      if (view) view.requestAnimationFrame(() => { if (alreadyOpenButton.isConnected) alreadyOpenButton.click() })
      else alreadyOpenButton.click()
    }
  }
  const worktree = form.rows.find(row => row.key === "worktree")
  if (noMachine) {
    const machineRow = setupRows.find(row => row.key === "machine")
    const hasSetupActions = setupActions !== undefined
    return (
      <>
      <Overlay label="New Room" className="app-popup new-room-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={closeDialog}>
        <div data-new-room className="app-popup-body">
          <div className="new-room-scroll">
            {hasSetupActions && machineRow ? (
              <div className="room-setup-list">
                <button
                  type="button"
                  className="room-setup-row"
                  data-row="machine"
                  data-autofocus
                  aria-haspopup="menu"
                  aria-expanded={choice?.key === "machine"}
                  onClick={event => setChoice(choice?.key === "machine" ? null : { key: "machine", trigger: event.currentTarget })}
                >
                  <Icon name={rowIcons.machine} />
                  <span className="room-setup-label">{machineRow.label}</span>
                  <strong>{machineRow.display}</strong>
                  <Icon name="chevron" />
                </button>
              </div>
            ) : null}
            {openMachines ? (
              <button
                type="button"
                className="nav-row nav-row-primary"
                data-action="add-this-machine"
                {...(!hasSetupActions ? { "data-autofocus": true } : {})}
                onClick={openAddMachine}
              >
                <Icon name="plus" />
                <span>Add this machine</span>
              </button>
            ) : null}
          </div>
          {choice?.trigger.closest(".shell-overlay") ? createPortal(<div data-new-room-choices ref={menu} className="provider-menu agent-option-submenu" role="menu" aria-label="Choose machine">{<PhoneSheet back={backChoice} opener={choice.trigger} deferFocus={compact} />}<div className="agent-option-choices">{choiceOptions.map(option => <button key={option.value} type="button" role="menuitemradio" aria-checked={false} data-value={option.value} data-tooltip={option.label} data-tooltip-overflow="span" disabled={option.disabled === true} className="agent-option-choice" onClick={() => selectChoice(option.value)}>{"icon" in option && typeof option.icon === "string" ? <Icon name={option.icon} /> : null}{option.detail ? <span className="kernel-choice-name"><span>{option.label}</span><small>{option.detail}</small></span> : <span>{option.label}</span>}</button>)}</div></div>, choice.trigger.closest(".shell-overlay")!) : null}
        </div>
      </Overlay>
      </>
    )
  }
  return (
    <>
    <Overlay label="New Room" className="app-popup new-room-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={closeDialog}>
      <form data-new-room className="app-popup-body" onSubmit={event => { event.preventDefault(); create() }}
        onKeyDown={event => { if (event.key === "Enter" && (event.metaKey || event.ctrlKey) && !choice) { event.preventDefault(); create() } }}>
        <div className="new-room-scroll">
        <div className="room-setup-list">
          {setupRows.map(row => {
            const providerSetup = row.key === "provider" && needsProvider
            const editing = editor?.key === row.key
            const hasChoices = (row.key === "machine" && (machineChoices.length > 1 || machineChoices.some(item => item.value === newManagedMachine || item.disabled))) || row.options.length > 0 || (row.key === "workspace" || ["account", "collaborations"].includes(row.key))
            const icon = row.key === "machine" ? (pendingMachine ? <Icon name="cloud" /> : present ? <KernelStatusOf kernels={kernels} id={kernel} /> : <Icon name={rowIcons[row.key]} />) : <Icon name={rowIcons[row.key]} />
            const label = <span className="room-setup-label">{row.label}</span>
            const rowError = rowErrorOf(row.key)
            const rowErrorId = rowError ? `${errorIdPrefix}-${row.key}` : undefined
            const errorEl = rowError ? <span id={rowErrorId} className="room-setup-error" role="alert" data-row-error={row.key}>{rowError}</span> : null
            if (editing) return <div key={row.key} tabIndex={-1} className="room-setup-row" data-row={row.key} data-invalid={rowError ? "true" : undefined}>{icon}{label}<input autoFocus aria-label={row.key === "workspace" ? "Workspace path" : row.label} aria-invalid={rowError ? "true" : undefined} aria-describedby={rowErrorId} value={editor.value} maxLength={row.key === "workspace" ? undefined : 80} placeholder={row.key === "alias" ? "Auto" : row.key === "agentName" ? defaultAgentName : undefined}
              onChange={event => { clearRefusalFor(row.key); setEditor({ ...editor, value: event.target.value }) }}
              onBlur={event => { if (!cancelledEditor.current) commitEditor(editor, !menu.current?.contains(event.relatedTarget as Node | null)) }}
              onKeyDown={event => {
                if (event.key === "Tab") { commitEditor(editor); return }
                if (event.key !== "Enter" && event.key !== "Escape") return
                event.preventDefault(); event.stopPropagation()
                if (event.key === "Enter") commitEditor(editor)
                else { cancelledEditor.current = true; setEditor(null); setChoice(null) }
                event.currentTarget.closest<HTMLElement>(".room-setup-row")?.focus()
              }} />{errorEl}{hasChoices ? <Icon name="chevron" /> : null}</div>
            const value = <strong {...(row.display === null && loading ? { "data-pending": "", "aria-busy": true } : {})}>{row.key === "provider" && row.value ? <ProviderIcon provider={row.value} /> : row.key === "permission" && row.value === "yolo" ? <Icon name="unlock" /> : null}{providerSetup ? "Set up a provider" : row.display ?? (loading ? "Loading…" : "—")}</strong>
            if (row.checked !== undefined) return <div key={row.key} className="room-setup-row" data-row={row.key} data-invalid={rowError ? "true" : undefined}>{icon}{label}<label className="new-room-check"><input type="checkbox" aria-label={row.label} checked={row.checked} onChange={event => { clearRefusalFor(row.key); setPicks({ ...picks, publish: event.target.checked }) }} /></label>{errorEl}</div>
            if (row.key === "machine" && !hasChoices) return <div key={row.key} className="room-setup-row" data-row={row.key} data-invalid={rowError ? "true" : undefined}>{icon}{label}{value}{errorEl}</div>
            if (row.key === "alias" || row.key === "agentName" || row.key === "workspace") return <div key={row.key} role="button" tabIndex={0} className="room-setup-row" data-row={row.key} data-invalid={rowError ? "true" : undefined} aria-describedby={rowErrorId}
              onClick={event => { cancelledEditor.current = false; setEditor({ key: row.key as "alias" | "agentName" | "workspace", value: row.key === "alias" ? alias : row.key === "agentName" ? agentName : workspacePath }); if (row.key === "workspace") setChoice({ key: "workspace", trigger: event.currentTarget }); else setChoice(null) }}
              onKeyDown={event => { if (event.key === "Enter" || event.key === " ") { event.preventDefault(); event.currentTarget.click() } }}>{icon}{label}{value}{errorEl}{hasChoices ? <Icon name="chevron" /> : null}</div>
            return <button key={row.key} type="button" className="room-setup-row" data-row={row.key} data-invalid={rowError ? "true" : undefined} aria-describedby={rowErrorId}
              {...(row.key === (focusMachine ? "machine" : "project") ? { "data-autofocus": true } : {})}
              {...(hasChoices ? { "aria-haspopup": "menu" as const, "aria-expanded": choice?.key === row.key } : {})}
              onClick={event => {
                setEditor(null)
                if (providerSetup) { setupAccounts(); return }
                if (hasChoices) { setPerson(null); setChoice(choice?.key === row.key ? null : { key: row.key, trigger: event.currentTarget }) }
              }}>{icon}{label}{value}{errorEl}{hasChoices || providerSetup ? <Icon name="chevron" /> : null}</button>
          })}
          {!kernelEntrySupportsServiceTier(present) && picks.serviceTier ? (
            <button
              type="button"
              className="room-setup-row"
              data-row="serviceTier"
              data-tooltip="This machine needs an update before speed tiers can be set. Click to clear to Standard."
              onClick={() => setPicks(current => ({ ...current, serviceTier: undefined }))}
            >
              <Icon name="bolt" />
              <span className="room-setup-label">Speed</span>
              <strong>{`${formatServiceTierLabel([], picks.serviceTier)} · Reset to Standard`}</strong>
            </button>
          ) : null}
        </div>
        {picks.project === "new" ? <label className="work-editor-field"><span>Name</span><input aria-label="Name" value={picks.projectName ?? ""} onChange={event => { setPicks({ ...picks, projectName: event.target.value }) }} onKeyDown={event => { if (event.key === "Enter" || event.key === "Escape") { event.preventDefault(); event.stopPropagation(); event.currentTarget.blur() } }} /></label> : null}
        </div>
        {choice?.trigger.closest(".shell-overlay") ? createPortal(<div data-new-room-choices ref={menu} className="provider-menu agent-option-submenu" role="menu" aria-label={person ? `Collaboration level for ${person.name}` : `Choose ${choiceRow?.label.toLowerCase()}`}>{!editingWorkspace && <PhoneSheet back={backChoice} opener={choice.trigger} deferFocus={compact} />}<div className="agent-option-choices">{choice.key === "collaborations" && navigator.prompts.canInviteByLink && !person && !people.length && peopleRead ? <button type="button" role="menuitem" className="agent-option-choice" disabled><span>No collaborators</span></button> : null}{choiceOptions.map(option => <button key={option.value} type="button" role="menuitemradio" aria-checked={option.value === (choice.key === "machine" ? (pendingMachine ? newManagedMachine : machine) : person ? picks.collaborators?.find(item => item.userId === person.userId)?.level : choiceRow?.value)} data-value={option.value} data-tooltip={option.label} data-tooltip-overflow="span"
          disabled={option.disabled === true} className={`agent-option-choice${option.value === (choice.key === "machine" ? (pendingMachine ? newManagedMachine : machine) : person ? picks.collaborators?.find(item => item.userId === person.userId)?.level : choiceRow?.value) ? " selected" : ""}`} onClick={() => selectChoice(option.value)}>{choice.key === "provider" ? <ProviderIcon provider={option.value} /> : choice.key === "permission" && option.value === "yolo" ? <Icon name="unlock" /> : "icon" in option && typeof option.icon === "string" ? <Icon name={option.icon} /> : null}{option.detail ? <span className="kernel-choice-name"><span>{option.label}</span><small>{option.detail}</small></span> : <span>{option.label}</span>}</button>)}{choice.key === "account" ? <ActionControl action="settings.open"><button type="button" role="menuitem" className="agent-option-choice" onClick={setupAccounts}><span>Link a new account</span></button></ActionControl> : null}</div></div>, (editingWorkspace && choice.trigger.closest("[data-phone-sheet]")) || choice.trigger.closest(".shell-overlay")!) : null}
        <div className="new-room-actions">
        {setupActions?.refusal ? <p className="machine-setup-error" role="alert">{setupActions.refusal.message}</p> : pendingMachine && setupActions?.busy ? <p className="machine-setup-error" role="alert">Another new machine is already starting. Wait for it or cancel it first.</p> : null}
        {!pendingMachine && launch.catalog !== null && launch.refreshing ? <p className="new-room-status" data-new-room-status="refreshing">Refreshing…</p> : null}
        {!pendingMachine && launch.catalog === null && !loading && kernel !== "" && !needsProvider ? <p className="new-room-status" data-new-room-status="cold-retry"><span>Providers not ready yet.</span><button type="button" className="new-room-retry" data-new-room-retry onClick={retryCatalog}>Retry</button></p> : null}
        {restored?.sliceRepairNeeded && !sliceRepairCleared && kernel === restored.kernel ? (
          <p className="new-room-status" role="alert" data-new-room-status="slice-repair">
            <span>{sliceRepairError ?? `Slices aren’t set up on ${kernelName || "the machine"} yet.`}</span>
            <button
              type="button"
              className="new-room-retry"
              data-slice-action="repair"
              disabled={sliceRepairing}
              onClick={() => {
                if (sliceRepairing || !kernel) return
                const targetKernel = kernel
                const choicesAtPress = latestCreateRef.current.snapshot
                setSliceRepairing(true)
                setSliceRepairError(null)
                void (async () => {
                  let succeeded = false
                  try {
                    const reply = await navigator.requestKernel(targetKernel as KernelId, repairMachineSlicesRequest())
                    const rec = typeof reply === "object" && reply !== null ? reply as Record<string, unknown> : null
                    const err = rec && typeof rec.Error === "object" && rec.Error !== null ? rec.Error as Record<string, unknown> : null
                    if (typeof err?.message === "string" && err.message.trim()) {
                      throw new Error(err.message.trim())
                    }
                    const repaired = rec && typeof rec.MachineSlicesRepaired === "object" && rec.MachineSlicesRepaired !== null ? rec.MachineSlicesRepaired as Record<string, unknown> : null
                    if (!repaired || repaired.status !== "repaired") {
                      throw new Error("Slices could not be set up on this machine yet.")
                    }
                    succeeded = true
                  } catch (error) {
                    if (!mountedRef.current) return
                    const msg = error instanceof Error ? error.message.trim() : String(error)
                    setSliceRepairError(msg || "Slices could not be set up on this machine yet.")
                  } finally {
                    if (mountedRef.current) setSliceRepairing(false)
                  }
                  if (succeeded && mountedRef.current) {
                    setSliceRepairCleared(true)
                    if (latestCreateRef.current.snapshot === choicesAtPress) {
                      latestCreateRef.current.create()
                    }
                  }
                })()
              }}
            >
              {sliceRepairing ? "Repairing…" : "Repair"}
            </button>
          </p>
        ) : null}
        {unreadyReason ? <p id={unreadyId} className="new-room-status" role="status" data-new-room-status="unready"><span>{unreadyReason}</span>{form.createAction === "accounts" ? <ActionControl action="settings.open"><button type="button" className="new-room-retry" data-new-room-accounts onClick={setupAccounts}>Accounts</button></ActionControl> : null}</p> : null}
        <button type="submit" className="create-room-button" disabled={waiting} aria-describedby={unreadyReason ? unreadyId : undefined}><Icon name="plus" /><span>Create Room</span></button>
        </div>
      </form>
    </Overlay>
    {leavingMachine && setupActions?.leaveUnfinished ? <KeepMachineQuestion note={setupActions.keepQuestion} name={leavingMachine} onDelete={() => setupActions.leaveUnfinished!("delete").then(left => { setLeavingMachine(null); const next = pendingCreate; setPendingCreate(null); if (left) { if (next) next(); else close() } })} onKeep={() => void setupActions.leaveUnfinished!("keep").then(left => { setLeavingMachine(null); const next = pendingCreate; setPendingCreate(null); if (left) { if (next) next(); else close() } })} onClose={() => { setLeavingMachine(null); setPendingCreate(null) }} /> : null}
    {confirmSavedRetry ? <Overlay label={`A Room may already exist on ${confirmSavedRetry}`} className="health-confirmation" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={() => { setConfirmSavedRetry(null); setPendingCreate(null) }}><p><strong>A Room may already exist on {confirmSavedRetry}.</strong></p><p>Check the Sidebar first so you do not create a duplicate Room. The saved machine will stay intact.</p><div className="health-confirmation-actions"><button type="button" className="workflow-settings-button" onClick={() => { setConfirmSavedRetry(null); setPendingCreate(null) }}>Cancel</button><button type="button" className="button-inverted" onClick={() => { const next = pendingCreate; setConfirmSavedRetry(null); setPendingCreate(null); next?.() }}>Create another Room</button></div></Overlay> : null}
    </>
  )
})
