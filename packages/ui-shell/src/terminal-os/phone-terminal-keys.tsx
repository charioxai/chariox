// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useLayoutEffect, useRef, useSyncExternalStore } from "react"
import { OpenArea } from "../design-system/OpenArea.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { isPhoneKeyboardDictateActive, subscribePhoneKeyboardDictateActive } from "../kernel-browser/phone-keyboard-sink.js"
import { Icon } from "./icon.js"
import { ActionControl } from "./action-control.js"
import { DictationBanner } from "./dictation-banner.js"
import { DictationInlineControls } from "./dictation-waveform.js"
import { isDictationLive, type DictationPhase } from "./use-dictation.js"

const keys = [
  { name: "Esc", label: "Esc", sequence: "\x1b" },
  { name: "Tab", label: "Tab", sequence: "\t" },
  { name: "Left", icon: "arrow-left", sequence: "\x1b[D" },
  { name: "Up", icon: "arrow-up", sequence: "\x1b[A" },
  { name: "Down", icon: "arrow-down", sequence: "\x1b[B" },
  { name: "Right", icon: "arrow-right", sequence: "\x1b[C" },
] as const

export interface PhoneTerminalDictation {
  readonly phase: DictationPhase
  readonly levels: readonly number[]
  readonly problem: string | null
  readonly canUnmuteMic: boolean
  readonly unmuting: boolean
  readonly onToggle: () => void
  readonly onCancel: () => void
  readonly onUnmuteAndRetry: () => void
  readonly onDismissProblem: () => void
}

export const PhoneTerminalKeys = memo(function PhoneTerminalKeys({
  ctrl,
  toggle,
  pressKey,
  dictation,
}: {
  ctrl: boolean
  toggle: () => void
  pressKey: (text: string) => void
  dictation?: PhoneTerminalDictation | undefined
}) {
  const keysRow = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    const screen = keysRow.current?.parentElement
    const view = screen?.ownerDocument.defaultView
    if (!screen || !view) return
    const viewport = view.visualViewport
    const host = screen.closest<HTMLElement>(".terminal-os")
    let lastCovered = ""
    const fit = () => {
      if (screen.ownerDocument.hidden || screen.closest("[hidden]")) return
      const unheldFull = Boolean(viewport && viewport.offsetTop === 0 && viewport.height >= view.innerHeight && !host?.style.height)
      const covered = !viewport || unheldFull ? 0 : Math.max(0, screen.getBoundingClientRect().bottom - viewport.height - viewport.offsetTop)
      const next = covered > 0 ? covered + "px" : ""
      if (next === lastCovered) return
      lastCovered = next
      if (next) screen.style.setProperty("--terminal-keyboard", next)
      else screen.style.removeProperty("--terminal-keyboard")
    }
    fit()
    viewport?.addEventListener("resize", fit)
    viewport?.addEventListener("scroll", fit, { passive: true })
    return () => {
      viewport?.removeEventListener("resize", fit)
      viewport?.removeEventListener("scroll", fit)
      if (lastCovered) screen.style.removeProperty("--terminal-keyboard")
    }
  }, [])
  const livePhase = dictation !== undefined && isDictationLive(dictation.phase) ? dictation.phase : null
  const dictating = livePhase !== null
  const keyboardOwnsDictate = useSyncExternalStore(
    subscribePhoneKeyboardDictateActive,
    isPhoneKeyboardDictateActive,
    () => false,
  )
  const showRowMic = dictation !== undefined && !keyboardOwnsDictate
  return <div ref={keysRow} role="toolbar" aria-label="Terminal keys" className="phone-terminal-keys" data-terminal-dictating={dictating ? "true" : undefined} onPointerDown={event => event.preventDefault()}>
    {dictation?.problem ? (
      <DictationBanner
        problem={dictation.problem}
        actionLabel={dictation.canUnmuteMic ? "Unmute" : undefined}
        actionBusy={dictation.unmuting}
        onAction={dictation.canUnmuteMic ? dictation.onUnmuteAndRetry : undefined}
        onDismiss={dictation.onDismissProblem}
      />
    ) : null}
    {livePhase && dictation ? (
      <DictationInlineControls
        phase={livePhase}
        levels={dictation.levels}
        cancelAction="terminal-dictation-cancel"
        onCancel={dictation.onCancel}
        stopAction="terminal-dictation-stop"
        onStop={dictation.onToggle}
      />
    ) : <>
      <ActionControl action="room.terminal"><OpenArea data-terminal-key="Ctrl" aria-pressed={ctrl} onClick={toggle}>Ctrl</OpenArea></ActionControl>
      {keys.map(key => <ActionControl key={key.name} action="room.terminal"><ToolbarButton data-terminal-key={key.name} label={key.name} onClick={() => pressKey(key.sequence)}>{"icon" in key ? <Icon name={key.icon} /> : key.label}</ToolbarButton></ActionControl>)}
      {showRowMic ? (
        <ActionControl action="room.terminal">
          <ToolbarButton
            data-terminal-key="Dictate"
            data-action="terminal-dictate"
            data-dictation-phase={dictation.phase}
            label="Dictate into terminal"
            aria-pressed={false}
            onClick={dictation.onToggle}
          >
            <Icon name="mic" />
          </ToolbarButton>
        </ActionControl>
      ) : null}
    </>}
  </div>
})
