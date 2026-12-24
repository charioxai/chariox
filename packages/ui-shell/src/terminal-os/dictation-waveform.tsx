// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared neutral bottom-row live audio waveform for active dictation (phone & desktop).
// Renders a flat dotted line when silent and neutral vertical level bars driven strictly by real mic audio.
// No font-size declarations (TS1), no red/danger tokens, no opaque solid fills, registry tokens only.
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo } from "react"
import { Icon } from "./icon.js"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import type { DictationPhase } from "./use-dictation.js"

export const dictationWaveformStyles = `
.terminal-os .dictation-waveform { display: flex; align-items: center; justify-content: center; gap: calc(var(--px) * 3); flex: 1 1 auto; min-width: calc(var(--px) * 44); height: calc(var(--px) * 24); padding: 0 calc(var(--px) * 6); overflow: hidden; }
.terminal-os .dictation-waveform-bar { width: calc(var(--px) * 2); height: calc(var(--px) * 20); border-radius: calc(var(--px) * 999); background: color-mix(in srgb, var(--ink) 26%, transparent); flex: 0 0 auto; transform-origin: center; will-change: transform; transition: transform calc(80 * var(--ms)) ease-out, background-color calc(80 * var(--ms)) ease-out; }
.terminal-os .dictation-waveform-bar[data-active="true"] { background: var(--ink); }
.terminal-os .dictation-waveform[data-dictation-waveform="transcribing"] .dictation-waveform-bar { background: color-mix(in srgb, var(--ink) 20%, transparent); }
.terminal-os .dictation-inline { display: flex; align-items: center; gap: var(--density-gap); padding: calc(var(--px) * 4) calc(var(--px) * 8); border-radius: var(--density-radius); border: var(--rule); border-color: color-mix(in srgb, var(--ink) 16%, transparent); background: var(--lens, color-mix(in srgb, var(--panel) 88%, transparent)); backdrop-filter: var(--frost, none); color: var(--ink); box-shadow: var(--window-shadow); }
.terminal-os .dictation-inline-cancel { display: inline-grid; place-items: center; width: calc(var(--px) * 30); height: calc(var(--px) * 30); border: var(--rule); border-color: color-mix(in srgb, var(--ink) 16%, transparent); border-radius: calc(var(--px) * 999); background: color-mix(in srgb, var(--ink) 8%, transparent); color: var(--ink); font: inherit; cursor: var(--cursor-pointer); touch-action: manipulation; flex: 0 0 auto; }
.terminal-os .dictation-inline-cancel:hover:not(:disabled), .terminal-os .dictation-inline-cancel:active:not(:disabled) { background: color-mix(in srgb, var(--ink) 12%, transparent); }
.terminal-os .dictation-inline-cancel .icon { width: calc(var(--px) * 16); height: calc(var(--px) * 16); }
.terminal-os .dictation-inline-stop { display: inline-flex; align-items: center; justify-content: center; min-height: calc(var(--px) * 30); padding: 0 calc(var(--px) * 12); border: var(--rule); border-color: color-mix(in srgb, var(--ink) 16%, transparent); border-radius: var(--density-radius); background: color-mix(in srgb, var(--ink) 8%, transparent); color: var(--ink); font: inherit; font-weight: 500; cursor: var(--cursor-pointer); touch-action: manipulation; flex: 0 0 auto; }
.terminal-os .dictation-inline-stop:hover:not(:disabled), .terminal-os .dictation-inline-stop:active:not(:disabled) { background: color-mix(in srgb, var(--ink) 12%, transparent); }
@media (max-width: 700px) { .terminal-os .dictation-inline-cancel { width: var(--touch-target); height: var(--touch-target); } .terminal-os .dictation-inline-stop { min-height: var(--touch-target); padding: 0 calc(var(--px) * 16); } }
@media (prefers-reduced-motion: reduce) { .terminal-os .dictation-waveform-bar { transition: none; } }
`
warmHeadStyle("dictation-waveform", dictationWaveformStyles)

export const DictationWaveform = memo(function DictationWaveform({
  phase,
  levels,
}: {
  readonly phase: Exclude<DictationPhase, "idle">
  readonly levels: readonly number[]
}) {
  useHeadStyle("dictation-waveform", dictationWaveformStyles)
  const silent = phase === "transcribing" || levels.every(level => level <= 0.01)
  return (
    <>
      <div
        className="dictation-waveform"
        role="status"
        aria-live="polite"
        aria-label={phase === "transcribing" ? "Transcribing" : "Listening"}
        data-dictation-waveform={phase}
        data-dictation-silent={silent ? "true" : "false"}
      >
        {levels.map((raw, index) => {
          const level = phase === "transcribing" ? 0 : Math.max(0, Math.min(1, raw))
          const active = level > 0.01
          // Scale a fixed 20px bar on the compositor instead of animating layout height every audio frame.
          const scale = active ? Math.round((0.1 + level * 0.9) * 1000) / 1000 : 0.1
          return (
            <span
              key={index}
              className="dictation-waveform-bar"
              data-active={active ? "true" : "false"}
              style={{ transform: `scaleY(${scale})` }}
            />
          )
        })}
      </div>
    </>
  )
})

export const DictationInlineControls = memo(function DictationInlineControls({
  phase,
  levels,
  cancelAction,
  onCancel,
  stopAction,
  onStop,
}: {
  readonly phase: Exclude<DictationPhase, "idle">
  readonly levels: readonly number[]
  readonly cancelAction?: string | undefined
  readonly onCancel?: (() => void) | undefined
  readonly stopAction: string
  readonly onStop: () => void
}) {
  return (
    <div className="dictation-inline" data-dictation-inline={phase}>
      {cancelAction && onCancel ? (
        <ToolbarButton
          className="dictation-inline-cancel"
          data-action={cancelAction}
          label="Cancel dictation"
          onMouseDown={event => event.preventDefault()}
          onPointerDown={event => event.preventDefault()}
          onClick={onCancel}
        >
          <Icon name="close" />
        </ToolbarButton>
      ) : null}
      <DictationWaveform phase={phase} levels={levels} />
      {phase === "listening" ? (
        <button
          type="button"
          className="dictation-inline-stop"
          data-action={stopAction}
          aria-label="Stop microphone"
          onMouseDown={event => event.preventDefault()}
          onPointerDown={event => event.preventDefault()}
          onClick={onStop}
        >
          Stop
        </button>
      ) : null}
    </div>
  )
})

export default DictationWaveform
