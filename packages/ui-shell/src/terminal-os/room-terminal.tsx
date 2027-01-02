// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type RefObject } from "react"
import { PhoneTerminalKeys, type PhoneTerminalDictation } from "./phone-terminal-keys.js"
import { ensureHeadStyle, useHeadStyle, warmHeadStyle } from "./head-style.js"
import { phoneTerminalStyles } from "./phone-terminal-styles.js"
import { reportUiError } from "./ui-error.js"
import { useDictation, useDictationKernel } from "./use-dictation.js"

warmHeadStyle("phone-terminal", phoneTerminalStyles)
import { Overlay } from "./overlay.js"
import { useCompact } from "./use-compact.js"
import { useServiceHistory } from "./programs/use-service-history.js"
import { claimFocus } from "./claim-focus.js"
import { kernelTerminalsResource, listedKernels, type DictationRecorder, type KernelId, type KernelLinkStatus, type Navigator, type OutlineKernel, type RoomAgent } from "@chariox/terminal-domain"
import { terminalLinkLine } from "./room-terminal-link-line.js"
import type { RoomTerminalSummary } from "@chariox/kernel-client/room-terminal-types"
import type { RoomTerminalTarget } from "@chariox/kernel-client/room-terminal"
import { TabText } from "../kernel-browser/tab-text.js"
import {
  isPhoneKeyboardActive,
  notifyBrowserKeyboardTap,
  registerBrowserKeyboardTarget,
  subscribePhoneKeyboardActive,
  type BrowserKeyboardTarget,
} from "../kernel-browser/phone-keyboard-sink.js"
import type { RoomBrowserClient, RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { useRoomTerminalCommands, type RoomTerminalResult } from "./room-terminal-commands.js"
import { useRoomLayoutTerminal } from "./room-view-layout.js"
import { roomAgentLine } from "./room-agent-line.js"
import { RoomRoute, type RoomMachine } from "./room-machine.js"
import { keepTerminalLink, takeTerminalLink } from "./kept-terminal-links.js"
import { areKeptTerminalScreensSuspended, clearKeptTerminalScreen, keptTerminalScreen, pruneKeptTerminalScreens, recordKeptTerminalOutput, recordKeptTerminalViewState, terminalScreenKey } from "./kept-terminal-screens.js"
import { useScreenLocked } from "./screen-lock-context.js"
import { holdRoomBrowserLink } from "./room-browser-link.js"
import { cachedRoomTerminalEmulator, loadRoomTerminalEmulator, type CreateRoomTerminalEmulator, type RoomTerminalEmulator } from "./room-terminal-emulator.js"
import { TerminalMachineLink } from "./room-terminal-machine-link.js"
import { RoomTerminalList, refusalText } from "./data/room-terminal-list.js"
import { prepareTerminalOnClient, RoomTerminalSession } from "./data/room-terminal-session.js"
import { useMenuKeys } from "./use-choice-menu.js"

/** The terminals a view shows: a Room's, or with no Room the kernel's own. */
const terminalTarget = (roomId: string | null): RoomTerminalTarget => roomId === null ? { kernelTerminal: true } : { sessionId: roomId }

/** Until the screen has a size, a terminal opens at what fits the view's box with the screen's glyph cell. */
const guessedSize = (box: HTMLElement | null) => ({ cols: Math.max(20, Math.floor(((box?.clientWidth ?? 0) - 16) / 7.2) || 80), rows: Math.max(5, Math.floor(((box?.clientHeight ?? 0) - 16) / 14.4) || 24) })

/** The most terminals the kernel keeps for one Room; it refuses a seventeenth. */
const maxTerminals = 16

/** A failure goes to the log; a refusal also goes to the pane, in the kernel's own words (see `refusalText`). */
const logFailure = (what: string) => (error: unknown) => console.warn(`The kernel did not ${what}`, error instanceof Error ? error.message : String(error))

const closeRefusal = (error: unknown): string => refusalText(error) ?? "Could not close this terminal. Try again."

/** Why a terminal ended, in one or two words. */
const endedWord = (status: RoomTerminalSummary["status"]) => {
  if (status.state !== "ended") return ""
  switch (status.outcome.reason) {
    case "kernel_restarted": return "Machine restarted"
    case "program_exited": return "Program exited"
    case "memory_limit": return "Memory limit reached"
    case "outside_end": return "Stopped"
  }
}

/** The agent whose program runs in the terminal, in the shape a Browser tab uses for its agent. */
const drivingAgent = (terminal: RoomTerminalSummary, agents: readonly RoomAgent[]) => {
  if (terminal.driver.state !== "busy" || terminal.driver.driven_by.kind !== "agent") return undefined
  const id = terminal.driver.driven_by.agent_id
  return { actor_id: `agent:${id}`, display_label: agents.find(agent => agent.id === id)?.name ?? id }
}

const hideCursor = new TextEncoder().encode("\x1b[?25l")

type TerminalDictationNavigator = Pick<Navigator, "dictation" | "openViewLink"> & { readonly requestKernel?: Navigator["requestKernel"] }

const noopTerminalKey = () => {}
const PENDING_TERMINAL_DICTATION: PhoneTerminalDictation = {
  phase: "idle",
  levels: [],
  problem: null,
  canUnmuteMic: false,
  unmuting: false,
  onToggle: noopTerminalKey,
  onCancel: noopTerminalKey,
  onUnmuteAndRetry: noopTerminalKey,
  onDismissProblem: noopTerminalKey,
}

const FALLBACK_DICTATION_NAVIGATOR: TerminalDictationNavigator = {
  openViewLink: () => () => {},
  dictation: {
    status: () => Promise.reject(new Error("Dictation unavailable")),
    transcribe: () => Promise.reject(new Error("Dictation unavailable")),
    downloadModel: () => Promise.reject(new Error("Dictation unavailable")),
    close: () => Promise.resolve(),
  },
} as unknown as TerminalDictationNavigator

type Link = { readonly client: RoomBrowserClient | null }

const holdTerminalLink = (host: RoomBrowserHost, kernelId: KernelId, onChange: (state: Link) => void) => {
  const kept = takeTerminalLink(host, kernelId)
  kept?.setOnChange(onChange)
  return kept ?? holdRoomBrowserLink(host, kernelId, onChange)
}

/**
 * Prepares a desktop Terminal window before mounting its frame: reuses/parks the kernel link, lists or opens
 * the first shell, and captures its first prompt bytes into the warm screen cache (capped at `maxMs`) so the
 * window appears once with its tab and prompt already painted instead of an empty canvas followed by output.
 */
const inFlightTerminalPreparations = new WeakMap<RoomBrowserHost, Map<KernelId, Promise<void>>>()

function measureCompactTerminalSize(create: CreateRoomTerminalEmulator | null): { readonly cols: number; readonly rows: number } {
  const fallback = { cols: 40, rows: 24 }
  if (!create || typeof document === "undefined") return fallback
  const layer = document.querySelector<HTMLElement>(".terminal-os > .shell > .desktop > .window-layer")
  if (!layer) return fallback
  ensureHeadStyle(document, "phone-terminal", phoneTerminalStyles)
  const frame = document.createElement("section")
  frame.className = "window-frame"
  frame.style.cssText = "position:absolute;inset:0;visibility:hidden;pointer-events:none;z-index:var(--z-behind);animation:none"
  // Match .shell[data-phone-window="true"] (where the phone dock hides) so .room-terminal-surface bottom inset matches the opened window.
  frame.style.setProperty("--phone-prompt-reserve", "calc(env(safe-area-inset-bottom) + var(--density-radius) + var(--phone-prompt-height, 3.375rem) + var(--density-radius))")
  const body = document.createElement("div")
  body.className = "window-body"
  const win = document.createElement("section")
  win.className = "workspace-surface workspace-terminal-window"
  win.dataset.terminalWindow = ""
  const term = document.createElement("section")
  term.className = "workspace-surface workspace-terminal"
  term.dataset.roomTerminal = ""
  const screens = document.createElement("div")
  screens.className = "room-terminal-screens"
  const screen = document.createElement("div")
  screen.className = "agent-terminal terminal-screen"
  screen.dataset.terminalKeys = "true"
  const surface = document.createElement("div")
  surface.className = "room-terminal-surface"
  screen.append(surface)
  screens.append(screen)
  term.append(screens)
  win.append(term)
  body.append(win)
  frame.append(body)
  layer.append(frame)
  try {
    const emu = create(surface, { onInput: () => {}, onResize: () => {} })
    try {
      const measured = emu.fit()
      if (measured && measured.cols > 0 && measured.rows > 0) return measured
    } finally {
      emu.dispose()
    }
  } catch { /* fall back to default size when layout or canvas is unavailable */ } finally {
    frame.remove()
  }
  return fallback
}

export function prepareMachineTerminal(
  host: RoomBrowserHost,
  navigator: Navigator,
  kernelId: KernelId,
  maxMs = 240,
  compact = false,
): Promise<void> | null {
  if (areKeptTerminalScreensSuspended()) return null
  const linkStatus = navigator.kernels.get().byId[kernelId]?.link
  if (needsTerminalUpdate(linkStatus) || terminalLinkLine(linkStatus) !== null) return null
  const view = navigator.data?.view(kernelTerminalsResource, kernelId, undefined)
  const remembered = view?.state === "data" ? view.data : []
  const existing = remembered.find(t => t.status.state === "running") ?? remembered[0]
  if (existing && keptTerminalScreen(host, terminalScreenKey(kernelId, null, existing.terminal_id)) && cachedRoomTerminalEmulator()) return null

  let byKernel = inFlightTerminalPreparations.get(host)
  const inflight = byKernel?.get(kernelId)
  if (inflight) return inflight
  if (!byKernel) {
    byKernel = new Map<KernelId, Promise<void>>()
    inFlightTerminalPreparations.set(host, byKernel)
  }

  const run = (async () => {
    const emulatorReady = loadRoomTerminalEmulator().catch(() => null)
    const compactSizeReady = compact ? emulatorReady.then(ctor => measureCompactTerminalSize(ctor)) : null
    let cancelled = false
    let resolveClient!: (client: RoomBrowserClient | null) => void
    let clientResolved = false
    const clientPromise = new Promise<RoomBrowserClient | null>(resolve => { resolveClient = resolve })
    const held = holdTerminalLink(host, kernelId, state => {
      if (state.client && !clientResolved) { clientResolved = true; resolveClient(state.client) }
    })
    const streamRef: { stop?: () => void } = {}
    const terminalWork = (async () => {
      const client = await clientPromise
      if (cancelled || !client || areKeptTerminalScreensSuspended()) return
      await prepareTerminalOnClient({
        client,
        target: terminalTarget(null),
        getOpenSize: async () => (compactSizeReady ? await compactSizeReady : { cols: 120, rows: 32 }),
        isCancelled: () => cancelled || areKeptTerminalScreensSuspended(),
        onTerminals: terminals => { navigator.data?.put(kernelTerminalsResource, kernelId, undefined, terminals) },
        alreadyCached: active => Boolean(keptTerminalScreen(host, terminalScreenKey(kernelId, null, active.terminal_id))),
        onFirstOutput: (active, data, nextOffset) => {
          const screenKey = terminalScreenKey(kernelId, null, active.terminal_id)
          recordKeptTerminalOutput(host, screenKey, data, nextOffset, true)
          if (active.cols > 0 && active.rows > 0) {
            recordKeptTerminalViewState(host, screenKey, { cols: active.cols, rows: active.rows, viewportY: 0, atBottom: true })
          }
        },
        onStream: stop => { streamRef.stop = stop },
      })
    })().catch(() => {})

    await new Promise<void>(resolve => {
      let done = false
      const finish = () => { if (done) return; done = true; clearTimeout(timer); resolve() }
      const timer = setTimeout(() => { cancelled = true; finish() }, maxMs)
      void Promise.all([emulatorReady, terminalWork]).finally(finish)
    })
    cancelled = true
    streamRef.stop?.()
    if (!clientResolved) { clientResolved = true; resolveClient(null) }
    keepTerminalLink(host, kernelId, held)
  })().finally(() => {
    const map = inFlightTerminalPreparations.get(host)
    if (map?.get(kernelId) === run) {
      map.delete(kernelId)
      if (map.size === 0) inFlightTerminalPreparations.delete(host)
    }
  })
  byKernel.set(kernelId, run)
  return run
}

/** The Room's Terminal view: the Room's terminals as tabs, the active one drawn by a terminal emulator. */
const RoomTerminal = memo(function RoomTerminal({ host, kernelId, roomId, agents, selectedAgent, machineOf, visible = true, offlineLine = null, navigator, dictationRecorder, openDictationSettings }: { readonly host: RoomBrowserHost; readonly kernelId: KernelId; readonly roomId: string | null; readonly name: string; readonly agents: readonly RoomAgent[]; readonly selectedAgent: string | null; readonly machineOf: (agentId: string) => RoomMachine | null; readonly visible?: boolean; /** What the one shared link state says of an unreachable kernel; shown only while there is no terminal to show. */ readonly offlineLine?: string | null; readonly navigator?: TerminalDictationNavigator | undefined; readonly dictationRecorder?: DictationRecorder | undefined; readonly openDictationSettings?: ((kernelId: KernelId | null) => void) | undefined }) {
  const [clientRef] = useState(() => new TerminalMachineLink())
  const visibleRef = useRef(visible)
  visibleRef.current = visible
  const list = useMemo(() => new RoomTerminalList({ client: () => clientRef.current, target: terminalTarget(roomId) }), [clientRef, host, kernelId, roomId])
  useEffect(() => {
    void loadRoomTerminalEmulator().catch(() => {})
    const held = holdTerminalLink(host, kernelId, (state: Link) => { clientRef.current = state.client; if (state.client && visibleRef.current) void list.refresh() })
    if (visibleRef.current) list.start()
    return () => { keepTerminalLink(host, kernelId, held); list.stop(); clientRef.current = null }
  }, [clientRef, host, kernelId, list])
  useEffect(() => {
    if (visible) list.start()
    else list.pause()
  }, [list, visible])
  return <TerminalTabs host={host} offlineLine={offlineLine} visible={visible} list={list} clientRef={clientRef} kernelId={kernelId} roomId={roomId} agents={agents} selectedAgent={selectedAgent} machineOf={machineOf} navigator={navigator} dictationRecorder={dictationRecorder} openDictationSettings={openDictationSettings} />
})

export default RoomTerminal

/** The close button of the terminal the question is about. A tab that comes back with the question is on the page only after this render. */
function useCloseButton(strip: RefObject<HTMLElement | null>, asking: string | null, shown: number): HTMLElement | null {
  const [button, setButton] = useState<HTMLElement | null>(null)
  useLayoutEffect(() => { setButton(asking === null ? null : strip.current?.querySelector<HTMLElement>(`[data-terminal-close="${asking}"]`) ?? null) }, [strip, asking, shown])
  return button
}

const TerminalTabs = memo(function TerminalTabs({ host, offlineLine, visible, list, clientRef, kernelId, roomId, agents, selectedAgent, machineOf, navigator, dictationRecorder, openDictationSettings }: { readonly host: RoomBrowserHost; readonly offlineLine: string | null; readonly visible: boolean; readonly list: RoomTerminalList; readonly clientRef: TerminalMachineLink; readonly kernelId: KernelId; readonly roomId: string | null; readonly agents: readonly RoomAgent[]; readonly selectedAgent: string | null; readonly machineOf: (agentId: string) => RoomMachine | null; readonly navigator?: TerminalDictationNavigator | undefined; readonly dictationRecorder?: DictationRecorder | undefined; readonly openDictationSettings?: ((kernelId: KernelId | null) => void) | undefined }) {
  const state = useSyncExternalStore(list.subscribe.bind(list), () => list.state)
  const [chosen, setChosen] = useState<string | null>(null)
  const phone = useCompact()
  useHeadStyle("phone-terminal", phoneTerminalStyles)
  const [choosing, setChoosing] = useState(false)
  const root = useRef<HTMLElement>(null)
  useRoomLayoutTerminal(root)
  const screens = useRef<HTMLDivElement>(null)
  const agentLine = useMemo(() => roomAgentLine(agents), [agents])
  const terminals = state.terminals
  useEffect(() => {
    if (state.loaded && state.refusal === null && state.notices.length === 0) {
      pruneKeptTerminalScreens(host, kernelId, roomId, new Set(terminals.map(terminal => terminal.terminal_id)))
    }
  }, [host, kernelId, roomId, state.loaded, state.refusal, state.notices.length, terminals])
  const canOpen = terminals.length < maxTerminals
  // The view opens on a shell that runs: an ended terminal first in the list must not take the keys while others run. Once picked, the pick stays until the person chooses another.
  const firstShown = terminals.find(terminal => terminal.status.state === "running") ?? terminals[0]
  const active = terminals.find(terminal => terminal.terminal_id === chosen) ?? firstShown
  const { back, forward } = useServiceHistory(active?.terminal_id ?? null, (a, b) => a === b, setChosen, id => terminals.some(terminal => terminal.terminal_id === id))
  useEffect(() => { if (chosen === null && state.loaded && firstShown) setChosen(firstShown.terminal_id) }, [chosen, state.loaded, firstShown?.terminal_id])
  const opening = useRef(false)
  // What the kernel said to the last New terminal it refused; the next one that opens clears it.
  const [openRefusal, setOpenRefusal] = useState<string | null>(null)
  const refusals = [openRefusal ?? state.refusal, ...state.notices].filter((text): text is string => text !== null)
  // A list the kernel refused says nothing of the agents' machines: the way on is the Room's own kernel, whatever agent is selected.
  const recovering = state.refusal !== null
  // A terminal whose program still runs is closed only after the user says so; the question is the Desk delete confirmation.
  const [asking, setAsking] = useState<string | null>(null)
  const confirmation = useRef<HTMLDivElement>(null)
  const tabStrip = useRef<HTMLDivElement>(null)
  // Many tabs scroll in the strip, as the Browser's do; the shown one is kept in view.
  useEffect(() => {
    const strip = tabStrip.current
    if (!strip || strip.ownerDocument.hidden || strip.closest("[hidden]")) return
    strip.querySelector(".window-tab.active")?.scrollIntoView({ block: "nearest", inline: "nearest" })
  }, [active?.terminal_id, terminals.length])
  const dismiss = useCallback(() => setAsking(null), [])
  useMenuKeys(useCloseButton(tabStrip, phone ? null : asking, terminals.length), confirmation, dismiss, false)
  const closeTerminal = async (id: string, unlessBusy = true) => {
    try {
      if (await list.close(id, unlessBusy) === "busy") setAsking(id)
      else { clearKeptTerminalScreen(host, terminalScreenKey(kernelId, roomId, id)); setOpenRefusal(null) }
    } catch (error) { setOpenRefusal(closeRefusal(error)); logFailure("close a Room terminal")(error) }
  }
  const asked = terminals.find(terminal => terminal.terminal_id === asking)
  // A new terminal opens on the machine of the agent selected in the Room; an agent without a machine of its own leaves it on the Room's kernel.
  const hostMachine = selectedAgent ? machineOf(selectedAgent) : null
  const canOpenHere = state.loaded && canOpen && (recovering || hostMachine?.reachable !== false)
  const openTerminal = () => {
    if (opening.current) return
    opening.current = true
    void list.open(guessedSize(screens.current), !recovering && hostMachine && selectedAgent ? selectedAgent : undefined).then(opened => { if (opened) { setOpenRefusal(null); setChosen(opened.terminal_id); setChoosing(false) } }, error => { setOpenRefusal(refusalText(error)); logFailure("open a Room terminal")(error) }).finally(() => { opening.current = false })
  }
  useRoomTerminalCommands(root, command => {
    const named = (wanted: string) => terminals.find(t => t.terminal_id === wanted) ?? terminals.find(t => t.title.trim().toLowerCase() === wanted.trim().toLowerCase())
    const notFound = (wanted: string): RoomTerminalResult => ({ done: false, code: "terminal_not_found", message: `No terminal "${wanted}" in this Room. Terminals: ${terminals.map(t => `"${t.title}" (${t.terminal_id})`).join(", ") || "none"}` })
    switch (command.kind) {
      case "new":
        if (!canOpenHere) return { done: false, code: "cannot_open_here", message: !state.loaded ? "The Room's terminal list is still loading; try again in a moment" : !canOpen ? `This Room already has the ${maxTerminals} terminals the kernel allows; close one first` : "No terminal can open here now: the machine of the selected agent is not reachable" }
        openTerminal()
        return { done: true }
      case "select": {
        const match = named(command.terminal)
        if (!match) return notFound(command.terminal)
        setChosen(match.terminal_id)
        return { done: true }
      }
      case "close": {
        const match = command.terminal === undefined ? active : named(command.terminal)
        if (!match) return notFound(command.terminal ?? "shown")
        if (terminals.length <= 1) return { done: false, code: "last_terminal", message: "The Room's last terminal stays open; open another one first" }
        if (command.force) { setAsking(null); void closeTerminal(match.terminal_id, false) }
        else void closeTerminal(match.terminal_id)
        return { done: true }
      }
      case "retry":
        void list.refresh()
        return { done: true }
    }
  })
  // A Room whose view is opened for the first time starts with one shell, in the project folder.
  const started = useRef(false)
  useEffect(() => {
    // A list the kernel refused, or one that could not ask a machine, may hide terminals that exist: the person chooses + instead of a second shell opening by itself.
    if (!state.loaded || started.current || state.refusal !== null || state.notices.length > 0) return
    started.current = true
    if (terminals.length === 0) openTerminal()
    // No ended shell is left alone on screen: the first view opens a new one when every one the kernel kept has ended (a restart ends them all), and the ended ones stay as tabs.
    else if (terminals.every(terminal => terminal.status.state === "ended")) openTerminal()
  })
  const sessions = <header className="workspace-related-header room-view-header">
      <div ref={tabStrip} className="room-view-tabs" role="tablist" aria-label="Terminals">
        {terminals.map(terminal => {
          const id = terminal.terminal_id
          const machine = terminal.host_agent ? machineOf(terminal.host_agent) : null
          return <div key={id} className={`window-tab${id === active?.terminal_id ? " active" : ""}`} role="presentation">
            <ActionControl action="room.terminal"><button type="button" className="window-tab-main" role="tab" aria-selected={id === active?.terminal_id} data-terminal-tab={id} data-tooltip={machine ? `${terminal.title} · ${machine.name}` : terminal.title} data-tooltip-placement="bottom" data-tooltip-overflow="span" onClick={() => { setChosen(id); setChoosing(false) }}>
              <Icon name="code" /><TabText label={terminal.title} agent={drivingAgent(terminal, agents)} agentLine={agentLine} />{machine ? <RoomRoute machine={machine} /> : null}
            </button></ActionControl>
            {terminals.length > 1 ? <ActionControl action="room.terminal"><button type="button" className="window-tab-action window-tab-close" data-terminal-close={id} aria-label={`Close ${terminal.title} terminal`} data-tooltip="Close terminal" data-tooltip-placement="bottom" onClick={() => { void closeTerminal(id) }}><Icon name="close" /></button></ActionControl> : null}
          </div>
        })}
      </div>
      <span className="room-view-header-actions">{canOpen ? <ActionControl action="room.terminal"><button type="button" className="pane-action" data-terminal-new aria-label="New terminal" data-tooltip="New terminal" data-tooltip-placement="bottom" disabled={!canOpenHere} onClick={openTerminal}><Icon name="plus" /></button></ActionControl> : null}</span>
    </header>
  const confirm = asked ? <div ref={confirmation} className="desk-delete-confirmation" role="alertdialog" aria-label={`Confirm closing ${asked.title}`}>
        <span><strong>Close {asked.title}?</strong><small>A program is still running.</small></span>
        <span className="dialog-actions">
          <ActionControl action="room.terminal"><button type="button" className="button-secondary" onClick={() => setAsking(null)}>Cancel</button></ActionControl>
          <ActionControl action="room.terminal"><button type="button" className="button-danger" data-solid="true" onClick={() => { setAsking(null); void closeTerminal(asked.terminal_id, false) }}>Close</button></ActionControl>
        </span>
      </div> : null
  return <section ref={root} className="workspace-surface workspace-terminal" data-room-terminal aria-label="Room terminal">
    {phone ? <>
      <ActionControl action="room.terminal"><button type="button" className="phone-terminal-chooser" data-phone-service-menu aria-label="Terminals" onClick={() => setChoosing(true)}><Icon name="code" /><span data-phone-service-subtitle>{active?.title ?? "Terminals"}</span></button></ActionControl>
      <ActionControl action="room.terminal"><button type="button" hidden disabled={!back} data-phone-service-back onClick={back}>Back</button></ActionControl>
      <ActionControl action="room.terminal"><button type="button" hidden disabled={!forward} data-phone-service-forward onClick={forward}>Forward</button></ActionControl>
      {choosing && visible && <Overlay label="Terminals" className="phone-terminal-sessions short-sheet" deferFocus="after-transition" onClose={() => setChoosing(false)}>{sessions}</Overlay>}
    </> : sessions}
    <div ref={screens} className="room-terminal-screens">
      {terminals.map(terminal => <TerminalScreen key={terminal.terminal_id} host={host} terminal={terminal} kernelId={kernelId} roomId={roomId} clientRef={clientRef} tabs={list} phone={phone} shown={visible && terminal.terminal_id === active?.terminal_id} navigator={navigator} dictationRecorder={dictationRecorder} openDictationSettings={openDictationSettings} />)}
      {phone && visible && terminals.length === 0 && !offlineLine && !state.loadFailed && refusals.length === 0 ? (
        <div className="agent-terminal terminal-screen" data-terminal-keys="true" data-terminal-keys-pending="true" role="log" aria-label="Terminal">
          <div className="room-terminal-surface" />
          <PhoneTerminalKeys ctrl={false} toggle={noopTerminalKey} pressKey={noopTerminalKey} dictation={PENDING_TERMINAL_DICTATION} />
        </div>
      ) : null}
      {phone && asked && visible ? <Overlay label={`Close ${asked.title}`} className="phone-terminal-confirm" deferFocus="after-transition" onClose={dismiss}>{confirm}</Overlay> : confirm}
      {offlineLine && terminals.length === 0 ? <section className="agent-work-stack" data-terminal-status-overlay aria-label="Machine offline"><article className="agent-work-item">
        <span className="work-kind">Offline</span><span className="work-copy" data-terminal-unreachable><span>{offlineLine}</span></span>
      </article></section> : state.loadFailed && terminals.length === 0 ? <section className="agent-work-stack" data-terminal-status-overlay aria-label="Terminals not loaded"><article className="agent-work-item">
        <span className="work-kind">Not loaded</span><span className="work-copy" data-terminal-load-failed><span>The terminals couldn't be loaded.</span></span>
        <span className="work-actions"><ActionControl action="room.terminal"><button type="button" className="work-icon-action" data-terminal-retry aria-label="Try again" data-tooltip="Try again" data-tooltip-placement="top" onClick={() => void list.refresh()}><Icon name="return" /></button></ActionControl></span>
      </article></section> : null}
    </div>
    {refusals.length > 0 ? <section className="agent-work-stack" aria-label="Terminal refused">{refusals.map(text => <article key={text} className="agent-work-item">
      <span className="work-kind">Refused</span><span className="work-copy" data-terminal-refusal data-tooltip={text} data-tooltip-overflow="span"><span>{text}</span></span>
    </article>)}</section> : null}
    {state.loadFailed && terminals.length > 0 ? <section className="agent-work-stack" aria-label="Terminals not loaded"><article className="agent-work-item">
      <span className="work-kind">Not loaded</span><span className="work-copy" data-terminal-load-failed><span>The terminals couldn't be loaded.</span></span>
      <span className="work-actions"><ActionControl action="room.terminal"><button type="button" className="work-icon-action" data-terminal-retry aria-label="Try again" data-tooltip="Try again" data-tooltip-placement="top" onClick={() => void list.refresh()}><Icon name="return" /></button></ActionControl></span>
    </article></section> : null}
    {active && active.status.state === "ended" ? <section className="agent-work-stack" aria-label="Terminal state"><article className="agent-work-item">
      <span className="work-kind">Ended</span><span className="work-copy" data-tooltip={active.status.description || undefined} data-tooltip-overflow={active.status.description === endedWord(active.status) ? "span" : undefined}><span>{endedWord(active.status)}</span></span>
      <span className="work-actions">{canOpen ? <ActionControl action="room.terminal"><button type="button" className="work-icon-action" data-terminal-new aria-label="New terminal" data-tooltip="New terminal" data-tooltip-placement="top" disabled={!canOpenHere} onClick={openTerminal}><Icon name="plus" /></button></ActionControl> : null}</span>
    </article></section> : null}
  </section>
})

/** One terminal's screen. It stays mounted, laid out at the view's size but not painted, while another tab shows: switching back never redraws from nothing, and rows drawn while it was away are never cut off by a later fit. */
const TerminalScreen = memo(function TerminalScreen({ host, terminal, kernelId, roomId, clientRef, tabs, shown, phone, navigator, dictationRecorder, openDictationSettings }: { readonly host: RoomBrowserHost; readonly phone: boolean; readonly terminal: RoomTerminalSummary; readonly kernelId: KernelId; readonly roomId: string | null; readonly clientRef: TerminalMachineLink; readonly tabs: RoomTerminalList; readonly shown: boolean; readonly navigator?: TerminalDictationNavigator | undefined; readonly dictationRecorder?: DictationRecorder | undefined; readonly openDictationSettings?: ((kernelId: KernelId | null) => void) | undefined }) {
  const screenLocked = useScreenLocked()
  const screenLockedRef = useRef(screenLocked)
  screenLockedRef.current = screenLocked
  // The emulator measures the box it opens in, so that box carries no padding of its own: the screen's inset is the surface's offset.
  const surface = useRef<HTMLDivElement>(null)
  const emulator = useRef<RoomTerminalEmulator | null>(null)
  const session = useRef<RoomTerminalSession | null>(null)
  const [ctrl, setCtrl] = useState(false)
  const [dictationProblem, setDictationProblem] = useState<string | null>(null)
  const control = useRef(false)
  const arm = (value: boolean) => { control.current = value; setCtrl(value) }
  const input = (data: Uint8Array) => {
    if (!latest.current.shown || latest.current.terminal.status.state === "ended") return
    if (control.current) {
      arm(false)
      const key = data[0] ?? 0
      if (data.length === 1) {
        if (key === 32) data = Uint8Array.of(0)
        else if (key === 63) data = Uint8Array.of(127)
        else if (key >= 64 && key < 127) data = Uint8Array.of(key & 31)
      }
    }
    session.current?.input(data)
  }
  const dictationKernelId = useDictationKernel(kernelId)
  const dictation = useDictation(
    {
      recorder: phone && navigator ? dictationRecorder : undefined,
      navigator: navigator ?? FALLBACK_DICTATION_NAVIGATOR,
      kernelId: dictationKernelId,
    },
    words => {
      const trimmed = words.trim()
      if (!trimmed) return
      arm(false)
      input(new TextEncoder().encode(trimmed))
      emulator.current?.focus()
    },
    message => {
      setDictationProblem(message)
      if (message) reportUiError("terminal-dictation", message)
    },
    `terminal:${kernelId}:${roomId ?? "machine"}:${terminal.terminal_id}`,
    () => {
      setDictationProblem("Set up dictation in Settings → Dictation, then try again.")
      openDictationSettings?.(dictationKernelId)
    },
  )
  const toggleDictation = useCallback(() => {
    setDictationProblem(null)
    dictation.toggle()
  }, [dictation.toggle])
  const cancelDictation = useCallback(() => {
    setDictationProblem(null)
    dictation.cancel()
  }, [dictation.cancel])
  const unmuteDictation = useCallback(() => {
    void dictation.unmuteAndRetry()
  }, [dictation.unmuteAndRetry])
  const dismissDictationProblem = useCallback(() => {
    setDictationProblem(null)
  }, [])
  const toggleDictationRef = useRef(toggleDictation)
  toggleDictationRef.current = toggleDictation
  useEffect(() => {
    if (!shown || !phone || terminal.status.state !== "running") {
      arm(false)
      setDictationProblem(null)
      dictation.cancel()
    }
  }, [shown, phone, terminal.status.state])
  const stopClaiming = useRef(() => {})
  const themeDirty = useRef(false)
  const latest = useRef({ shown, terminal })
  latest.current = { shown, terminal }
  // Showing a screen says its size to the kernel again, even when it is the size sent last: another client may have changed it since.
  const fit = (force = false) => {
    const size = emulator.current?.fit()
    // The kernel refuses a size, like keys, for a terminal that has ended: the pane keeps what it drew.
    if (size && latest.current.terminal.status.state !== "ended") session.current?.resize(size.cols, size.rows, force)
  }
  useLayoutEffect(() => {
    let disposed = false
    let stopObserving = () => {}
    const screenKey = terminalScreenKey(kernelId, roomId, terminal.terminal_id)
    const mount = (create: CreateRoomTerminalEmulator) => {
      if (disposed || !surface.current) return
      const element = surface.current
      const kept = screenLockedRef.current || areKeptTerminalScreensSuspended() ? null : keptTerminalScreen(host, screenKey)
      const initialSize = kept?.cols && kept?.rows ? { cols: kept.cols, rows: kept.rows } : undefined
      const made = create(element, { onInput: input, onResize: (cols, rows) => { if (latest.current.terminal.status.state !== "ended") session.current?.resize(cols, rows) }, ...(initialSize ? { initialSize } : {}) })
      emulator.current = made
      const encoder = new TextEncoder()
      const textarea = element.querySelector<HTMLTextAreaElement>("textarea")
      let unregisterKeyboard = () => {}
      if (textarea) {
        const syncInputMode = () => {
          if (isPhoneKeyboardActive()) textarea.setAttribute("inputmode", "none")
          else textarea.removeAttribute("inputmode")
        }
        syncInputMode()
        const stopActive = subscribePhoneKeyboardActive(syncInputMode)
        const target: BrowserKeyboardTarget = {
          element: textarea,
          sendText: text => { input(encoder.encode(text)) },
          sendKey: key => {
            if (key === "Backspace") input(Uint8Array.of(0x7f))
            else if (key === "Enter") input(Uint8Array.of(0x0d))
            else if (key === "Escape") input(Uint8Array.of(0x1b))
            else if (key === "Tab") input(Uint8Array.of(0x09))
          },
          dictate: () => {
            if (!latest.current.shown || latest.current.terminal.status.state === "ended") return
            toggleDictationRef.current()
          },
          isConnected: () => textarea.isConnected,
          dismiss: () => { textarea.blur() },
        }
        const unregisterTarget = registerBrowserKeyboardTarget(textarea, target)
        const onPointerDown = () => { if (isPhoneKeyboardActive()) notifyBrowserKeyboardTap(target) }
        element.addEventListener("pointerdown", onPointerDown, { capture: true, passive: true })
        unregisterKeyboard = () => {
          element.removeEventListener("pointerdown", onPointerDown, true)
          stopActive()
          unregisterTarget()
          textarea.removeAttribute("inputmode")
        }
      }
      let initialReady: Promise<void> | undefined
      if (kept) {
        initialReady = made.screen.write(kept.bytes, true).then(() => {
          if (!disposed && kept.viewportY !== undefined) {
            made.restoreScroll?.({ viewportY: kept.viewportY, atBottom: kept.atBottom ?? true })
          }
        })
        made.screen.ready()
      }
      session.current = new RoomTerminalSession({
        client: () => clientRef.ready(),
        target: roomId !== null && terminal.host_agent ? { sessionId: roomId, hostAgent: terminal.host_agent } : terminalTarget(roomId),
        terminalId: terminal.terminal_id, screen: made.screen,
        initialOffset: kept?.offset,
        initialReady,
        ...(terminal.cols > 0 && terminal.rows > 0 ? { initialSize: { cols: terminal.cols, rows: terminal.rows } } : {}),
        onOutput: (data, nextOffset, reset) => {
          if (!screenLockedRef.current && !areKeptTerminalScreensSuspended()) recordKeptTerminalOutput(host, screenKey, data, nextOffset, reset)
        },
        // An ended terminal shows what it last drew, without a cursor waiting for keys.
        onSummary: summary => { if (summary.status.state === "ended") void made.screen.write(hideCursor) },
        tabs,
      })
      const isHidden = () => !latest.current.shown || element.ownerDocument.hidden || element.closest("[hidden]") !== null
      const syncVisibility = () => {
        const visible = latest.current.shown && element.ownerDocument.visibilityState !== "hidden"
        session.current?.setVisible(visible)
        if (visible && themeDirty.current && element.closest("[hidden]") === null) {
          themeDirty.current = false
          made.applyTheme()
        }
      }
      syncVisibility()
      element.ownerDocument.addEventListener("visibilitychange", syncVisibility)
      session.current.start()
      const view = element.ownerDocument.defaultView!
      const sized = typeof view.ResizeObserver === "function" ? new view.ResizeObserver(() => {
        if (themeDirty.current && !isHidden()) {
          themeDirty.current = false
          made.applyTheme()
        }
        // A tab behind another follows the view's size too: its program keeps printing, and what it prints for an old width stays broken. A box without a size changes nothing.
        fit()
      }) : null
      sized?.observe(element)
      const themed = new view.MutationObserver(() => {
        // Hidden retained phone windows defer xterm theme recalculation until revealed (Row 1394).
        if (isHidden()) {
          themeDirty.current = true
          return
        }
        themeDirty.current = false
        made.applyTheme()
      })
      const shell = element.closest(".terminal-os") ?? document.documentElement
      for (const target of new Set([shell, document.documentElement])) themed.observe(target, { attributes: true, attributeFilter: ["data-theme", "data-look", "class", "style"] })
      stopObserving = () => { unregisterKeyboard(); sized?.disconnect(); themed.disconnect(); element.ownerDocument.removeEventListener("visibilitychange", syncVisibility) }
      if (!initialSize) fit(false)
      if (latest.current.shown) stopClaiming.current = claimFocus(() => made.focus(), element)
    }
    const cached = cachedRoomTerminalEmulator()
    if (cached) mount(cached)
    else void loadRoomTerminalEmulator().then(mount, () => {})
    return () => {
      if (!screenLockedRef.current && !areKeptTerminalScreensSuspended() && emulator.current?.scrollState) {
        recordKeptTerminalViewState(host, screenKey, emulator.current.scrollState())
      }
      disposed = true; stopClaiming.current(); stopObserving(); session.current?.stop(); emulator.current?.dispose(); session.current = null; emulator.current = null
    }
  }, [host, kernelId, terminal.terminal_id, roomId])
  const prevShownRef = useRef(shown)
  useEffect(() => {
    const wasShown = prevShownRef.current
    prevShownRef.current = shown
    session.current?.setVisible(shown && surface.current?.ownerDocument.visibilityState !== "hidden")
    if (!shown || !emulator.current) return
    themeDirty.current = false
    emulator.current.applyTheme()
    if (!wasShown) fit(true)
    stopClaiming.current()
    stopClaiming.current = claimFocus(() => emulator.current?.focus(), surface.current!)
  }, [shown])
  const showPhoneKeys = phone && shown && terminal.status.state === "running"
  const terminalDictation = useMemo<PhoneTerminalDictation | undefined>(() => {
    if (!showPhoneKeys) return undefined
    return {
      phase: dictation.phase,
      levels: dictation.levels,
      problem: dictationProblem,
      canUnmuteMic: dictation.canUnmuteMic,
      unmuting: dictation.unmuting,
      onToggle: toggleDictation,
      onCancel: cancelDictation,
      onUnmuteAndRetry: unmuteDictation,
      onDismissProblem: dismissDictationProblem,
    }
  }, [showPhoneKeys, dictation.phase, dictation.levels, dictationProblem, dictation.canUnmuteMic, dictation.unmuting, toggleDictation, cancelDictation, unmuteDictation, dismissDictationProblem])
  return <div className="agent-terminal terminal-screen" data-room-terminal-screen={terminal.terminal_id} data-terminal-keys={showPhoneKeys ? "true" : undefined} role="log" aria-label={`${terminal.title} terminal`} hidden={!shown}><div ref={surface} className="room-terminal-surface" />
    {showPhoneKeys && <PhoneTerminalKeys ctrl={ctrl} toggle={() => { arm(!control.current); emulator.current?.focus() }} pressKey={text => { arm(false); input(new TextEncoder().encode(text)); emulator.current?.focus() }} dictation={terminalDictation} />}
  </div>
})

interface KernelTerminalPool {
  readonly kernelId: KernelId
  readonly list: RoomTerminalList
  readonly clientRef: TerminalMachineLink
  attached: boolean
  /** Attaches link, list subscription, and polling after commit (never during render). */
  readonly attach: () => void
  /** `keep`: the window closed, and the machine's link waits a while for the next one. */
  readonly close: (keep?: boolean) => void
}

const terminalMinProtocol = 1012
const needsTerminalUpdate = (link: KernelLinkStatus | null | undefined) => link?.state === "ready" && typeof link.protocol === "number" && link.protocol < terminalMinProtocol

/**
 * The Terminal program: the terminals of the selected machine. The terminals of every other machine stay
 * listed in the background, so choosing that machine in the top bar shows them at once; they keep running on their machines either way.
 */
export const MachineTerminal = memo(function MachineTerminal({ navigator, host, selected, kernels: inventory, visible = true, dictationRecorder, openDictationSettings }: { readonly navigator: Navigator; readonly host: RoomBrowserHost; readonly selected: OutlineKernel | null; readonly kernels: readonly OutlineKernel[]; readonly visible?: boolean; readonly dictationRecorder?: DictationRecorder | undefined; readonly openDictationSettings?: ((kernelId: KernelId | null) => void) | undefined }) {
  // Only the machines a person can choose hold terminals: an offline, stopped or stale kernel is not asked, defaulted to or counted.
  const kernels = useMemo(() => listedKernels(inventory).filter(kernel => kernel.availability.listed), [inventory])
  const pools = useRef(new Map<KernelId, KernelTerminalPool>())
  const visibleRef = useRef(visible)
  visibleRef.current = visible
  const [, bump] = useState(0)
  const [chosen, setChosen] = useState<string | null>(null)
  const [openRefusal, setOpenRefusal] = useState<string | null>(null)
  const [asking, setAsking] = useState<string | null>(null)
  const phone = useCompact()
  useHeadStyle("phone-terminal", phoneTerminalStyles)
  const [choosing, setChoosing] = useState(false)
  const screens = useRef<HTMLDivElement>(null)
  const tabStrip = useRef<HTMLDivElement>(null)
  const confirmation = useRef<HTMLDivElement>(null)
  const opening = useRef(false)
  const started = useRef(new Set<KernelId>())

  const rememberedOf = (kernelId: KernelId): readonly RoomTerminalSummary[] => {
    const view = navigator.data?.view(kernelTerminalsResource, kernelId, undefined)
    return view?.state === "data" ? view.data : []
  }

  const kernelIds = kernels.map(k => k.id).join("\n")
  const outdatedKey = useSyncExternalStore(
    navigator.kernels.subscribe,
    () => {
      const byId = navigator.kernels.get().byId
      return inventory.map(k => `${k.id}:${needsTerminalUpdate(byId[k.id]?.link) ? 1 : 0}`).join("\n")
    },
  )
  const byIdForPools = navigator.kernels.get().byId
  const ensurePool = (id: KernelId): KernelTerminalPool => {
    const existing = pools.current.get(id)
    if (existing) return existing
    const clientRef = new TerminalMachineLink()
    const list = new RoomTerminalList({
      client: () => clientRef.current,
      target: terminalTarget(null),
      initial: rememberedOf(id),
      onTerminals: terminals => {
        navigator.data?.put(kernelTerminalsResource, id, undefined, terminals)
        if (list.state.loaded && list.state.refusal === null && list.state.notices.length === 0) {
          pruneKeptTerminalScreens(host, id, null, new Set(terminals.map(terminal => terminal.terminal_id)))
        }
      },
    })
    let detach: ((keep?: boolean) => void) | null = null
    const created: KernelTerminalPool = {
      kernelId: id,
      list,
      clientRef,
      attached: false,
      attach: () => {
        if (created.attached) return
        created.attached = true
        const unsub = list.subscribe(() => bump(v => v + 1))
        const held = holdTerminalLink(host, id, (state: Link) => { clientRef.current = state.client; if (state.client && visibleRef.current) void list.refresh() })
        if (visibleRef.current) list.start()
        detach = (keep = false) => {
          created.attached = false
          unsub()
          if (keep) keepTerminalLink(host, id, held)
          else held.close()
          list.stop()
          clientRef.current = null
        }
      },
      close: (keep = false) => {
        const stop = detach
        detach = null
        if (stop) stop(keep)
        else { list.stop(); clientRef.current = null }
      },
    }
    pools.current.set(id, created)
    return created
  }
  if (selected && kernels.some(k => k.id === selected.id) && !needsTerminalUpdate(byIdForPools[selected.id]?.link)) {
    ensurePool(selected.id)
  }
  useEffect(() => {
    void loadRoomTerminalEmulator().catch(() => {})
    const byId = navigator.kernels.get().byId
    const usable = (kernel: OutlineKernel) => !needsTerminalUpdate(byId[kernel.id]?.link)
    // A machine whose terminals the window holds keeps them while it cannot be chosen (asleep, unreachable): its tabs, screens and
    // footer stay with what they last showed (UI rule 6). They go only when it leaves the person's machines or needs an update.
    // A machine dropped before it showed any terminal has nothing to keep: it goes like one never reached.
    const listed = new Set(kernels.map(k => k.id))
    const kept = new Set(inventory.filter(usable).map(k => k.id))
    let changed = false
    for (const [id, pool] of [...pools.current.entries()]) {
      if (!kept.has(id) || !listed.has(id) && pool.list.state.terminals.length === 0) { pool.close(); pools.current.delete(id); changed = true }
    }
    for (const id of kernels.filter(usable).map(k => k.id)) {
      const existed = pools.current.has(id)
      const pool = ensurePool(id)
      pool.attach()
      if (!existed) changed = true
    }
    if (changed) bump(v => v + 1)
  }, [host, navigator, kernelIds, outdatedKey])
  useEffect(() => {
    for (const pool of pools.current.values()) {
      if (!pool.attached) continue
      if (visible) pool.list.start()
      else pool.list.pause()
    }
  }, [visible, kernelIds, outdatedKey])
  useEffect(() => {
    const store = navigator.data
    if (!store) return
    return store.subscribe(() => {
      for (const [id, pool] of pools.current.entries()) pool.list.seed(rememberedOf(id))
      bump(v => v + 1)
    })
  }, [navigator])
  useEffect(() => () => { for (const pool of pools.current.values()) pool.close(true) }, [])

  // Only the selected machine's terminals are shown, falling back to remembered terminals before its pool attaches.
  const pool = selected ? pools.current.get(selected.id) : undefined
  const selectedTerminals = selected ? (pool ? pool.list.state.terminals : rememberedOf(selected.id)) : []
  const entries = selected ? selectedTerminals.map(terminal => ({ key: `${selected.id}:${terminal.terminal_id}`, kernel: selected, terminal, pool: pool ?? null })) : []
  const firstShown = entries.find(entry => entry.terminal.status.state === "running") ?? entries[0]
  const active = entries.find(entry => entry.key === chosen) ?? firstShown
  const { back, forward } = useServiceHistory(active?.key ?? null, (a, b) => a === b, setChosen, key => entries.some(entry => entry.key === key))
  useEffect(() => { if (chosen === null && firstShown) setChosen(firstShown.key) }, [chosen, firstShown?.key])
  useEffect(() => {
    const strip = tabStrip.current
    if (!strip || strip.ownerDocument.hidden || strip.closest("[hidden]")) return
    strip.querySelector(".window-tab.active")?.scrollIntoView({ block: "nearest", inline: "nearest" })
  }, [active?.key, entries.length])

  const footerLink = useSyncExternalStore(
    navigator.kernels.subscribe,
    () => (selected ? navigator.kernels.get().byId[selected.id]?.link : undefined),
  )
  const footerOutdated = needsTerminalUpdate(footerLink)
  const offlineLine = footerOutdated ? "Update Chariox on this machine to use its terminals." : terminalLinkLine(footerLink)

  const openOnKernel = (kernelId: KernelId) => {
    const pool = pools.current.get(kernelId)
    if (!pool || opening.current) return
    if (pool.list.state.terminals.length >= maxTerminals) { setOpenRefusal(`This machine already has ${maxTerminals} terminals; close one first.`); return }
    opening.current = true
    void pool.list.open(guessedSize(screens.current)).then(opened => {
      if (opened) { setOpenRefusal(null); setChosen(`${kernelId}:${opened.terminal_id}`); setChoosing(false) }
    }, error => {
      setOpenRefusal(refusalText(error)); logFailure("open a kernel terminal")(error)
    }).finally(() => { opening.current = false })
  }

  useEffect(() => {
    if (!selected || started.current.has(selected.id)) return
    if (!pool || !pool.list.state.loaded || pool.list.state.refusal !== null || pool.list.state.notices.length > 0) return
    // A machine gets its first shell once, the first time its list has answered and holds no running terminal.
    started.current.add(selected.id)
    if (entries.length === 0 || entries.every(entry => entry.terminal.status.state === "ended")) openOnKernel(selected.id)
  })

  const dismiss = useCallback(() => setAsking(null), [])
  useMenuKeys(useCloseButton(tabStrip, phone ? null : asking, entries.length), confirmation, dismiss, false)
  const closeEntry = async (entry: (typeof entries)[number], unlessBusy = true) => {
    if (!entry.pool) return
    try {
      if (await entry.pool.list.close(entry.terminal.terminal_id, unlessBusy) === "busy") setAsking(entry.key)
      else { clearKeptTerminalScreen(host, terminalScreenKey(entry.kernel.id, null, entry.terminal.terminal_id)); setOpenRefusal(null) }
    } catch (error) { setOpenRefusal(closeRefusal(error)); logFailure("close a kernel terminal")(error) }
  }
  const asked = entries.find(entry => entry.key === asking)
  const refusals = [openRefusal, ...kernels.flatMap(k => { const st = pools.current.get(k.id)?.list.state; return st ? [st.refusal, ...st.notices] : [] })].filter((text): text is string => text !== null)
  const canOpen = !!pool && pool.list.state.loaded && pool.list.state.terminals.length < maxTerminals

  const openingTab = entries.length === 0 && !offlineLine && !pool?.list.state.loadFailed && refusals.length === 0
  const sessions = <header className="workspace-related-header room-view-header">
    <div ref={tabStrip} className="room-view-tabs" role="tablist" aria-label="Terminals">
      {entries.map(entry => {
        const id = entry.terminal.terminal_id
        return <div key={entry.key} className={`window-tab${entry.key === active?.key ? " active" : ""}`} role="presentation">
          <button type="button" className="window-tab-main" role="tab" aria-selected={entry.key === active?.key} data-terminal-tab={id} data-terminal-kernel={entry.kernel.id}
            data-tooltip={entry.terminal.title} data-tooltip-placement="bottom" data-tooltip-overflow="span"
            onClick={() => { setChosen(entry.key); setChoosing(false) }}>
            <Icon name="code" /><TabText label={entry.terminal.title} agent={undefined} agentLine={undefined} />
          </button>
          {entries.length > 1 ? <button type="button" className="window-tab-action window-tab-close" data-terminal-close={entry.key} aria-label={`Close ${entry.terminal.title} terminal`} data-tooltip="Close terminal" data-tooltip-placement="bottom" onClick={() => { void closeEntry(entry) }}><Icon name="close" /></button> : null}
        </div>
      })}
      {openingTab ? <div className="window-tab active" data-opening-tab role="presentation"><button type="button" className="window-tab-main" role="tab" aria-selected aria-busy disabled><Icon name="code" /><TabText label="Terminal" agent={undefined} agentLine={undefined} /></button></div> : null}
    </div>
    <span className="room-view-header-actions">
      <button type="button" className="pane-action" data-terminal-new aria-label="New terminal" data-tooltip="New terminal" data-tooltip-placement="bottom" disabled={!canOpen} onClick={() => { if (selected) openOnKernel(selected.id) }}><Icon name="plus" /></button>
    </span>
  </header>

  const confirm = asked ? <div ref={confirmation} className="desk-delete-confirmation" role="alertdialog" aria-label={`Confirm closing ${asked.terminal.title}`}>
    <span><strong>Close {asked.terminal.title}?</strong><small>A program is still running.</small></span>
    <span className="dialog-actions">
      <button type="button" className="button-secondary" onClick={() => setAsking(null)}>Cancel</button>
      <button type="button" className="button-danger" data-solid="true" onClick={() => { setAsking(null); void closeEntry(asked, false) }}>Close</button>
    </span>
  </div> : null

  return <section className="workspace-surface workspace-terminal" data-room-terminal aria-label="Terminal">
    {phone ? <>
      <button type="button" className="phone-terminal-chooser" data-phone-service-menu aria-label="Terminals" onClick={() => setChoosing(true)}><Icon name="code" /><span data-phone-service-subtitle>{active?.terminal.title ?? "Terminals"}</span></button>
      <button type="button" hidden disabled={!back} data-phone-service-back onClick={back}>Back</button>
      <button type="button" hidden disabled={!forward} data-phone-service-forward onClick={forward}>Forward</button>
      {choosing && visible && <Overlay label="Terminals" className="phone-terminal-sessions short-sheet" deferFocus="after-transition" onClose={() => setChoosing(false)}>{sessions}</Overlay>}
    </> : sessions}
    <div ref={screens} className="room-terminal-screens">
      {entries.map(entry => entry.pool ? <TerminalScreen key={entry.key} host={host} terminal={entry.terminal} kernelId={entry.kernel.id} roomId={null} clientRef={entry.pool.clientRef} tabs={entry.pool.list} phone={phone} shown={visible && entry.key === active?.key} navigator={navigator} dictationRecorder={dictationRecorder} openDictationSettings={openDictationSettings} /> : null)}
      {phone && visible && openingTab ? (
        <div className="agent-terminal terminal-screen" data-terminal-keys="true" data-terminal-keys-pending="true" role="log" aria-label="Terminal">
          <div className="room-terminal-surface" />
          <PhoneTerminalKeys ctrl={false} toggle={noopTerminalKey} pressKey={noopTerminalKey} dictation={PENDING_TERMINAL_DICTATION} />
        </div>
      ) : null}
      {phone && asked && visible ? <Overlay label={`Close ${asked.terminal.title}`} className="phone-terminal-confirm" deferFocus="after-transition" onClose={dismiss}>{confirm}</Overlay> : confirm}
      {offlineLine && entries.length === 0 ? <section className="agent-work-stack" data-terminal-status-overlay aria-label="Machine offline"><article className="agent-work-item">
        <span className="work-kind">{footerOutdated ? "Update" : "Offline"}</span><span className="work-copy" data-terminal-unreachable><span>{offlineLine}</span></span>
      </article></section> : pool?.list.state.loadFailed && entries.length === 0 ? <section className="agent-work-stack" data-terminal-status-overlay aria-label="Terminals not loaded"><article className="agent-work-item">
        <span className="work-kind">Not loaded</span><span className="work-copy" data-terminal-load-failed><span>The terminals couldn't be loaded.</span></span>
        <span className="work-actions"><button type="button" className="work-icon-action" data-terminal-retry aria-label="Try again" data-tooltip="Try again" data-tooltip-placement="top" onClick={() => void pool?.list.refresh()}><Icon name="return" /></button></span>
      </article></section> : null}
    </div>
    {refusals.length > 0 ? <section className="agent-work-stack" aria-label="Terminal refused">{refusals.map(text => <article key={text} className="agent-work-item">
      <span className="work-kind">Refused</span><span className="work-copy" data-terminal-refusal data-tooltip={text} data-tooltip-overflow="span"><span>{text}</span></span>
    </article>)}</section> : null}
    {active && active.terminal.status.state === "ended" ? <section className="agent-work-stack" aria-label="Terminal state"><article className="agent-work-item">
      <span className="work-kind">Ended</span><span className="work-copy" data-tooltip={active.terminal.status.description || undefined} data-tooltip-overflow={active.terminal.status.description === endedWord(active.terminal.status) ? "span" : undefined}><span>{endedWord(active.terminal.status)}</span></span>
      <span className="work-actions"><button type="button" className="work-icon-action" data-terminal-new aria-label="New terminal" data-tooltip="New terminal" data-tooltip-placement="top" onClick={() => openOnKernel(active.kernel.id)}><Icon name="plus" /></button></span>
    </article></section> : null}
  </section>
})
