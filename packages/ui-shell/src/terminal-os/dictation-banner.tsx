// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared inline dictation error banner (including one-tap Unmute when muted), lazy-loaded out of the initial bundle.
// Active listening uses the neutral bottom-row DictationWaveform instead of a top status banner. No font-size declarations (TS1).
import { memo, useLayoutEffect, useRef } from "react"
import { OpenArea } from "../design-system/OpenArea.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"

export const dictationBannerStyles = `
.terminal-os .dictation-error { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); padding: calc(var(--px) * 6) calc(var(--px) * 10); border-radius: var(--density-radius); border: var(--rule); border-color: color-mix(in srgb, var(--ink) 16%, transparent); background: color-mix(in srgb, var(--panel) 64%, transparent); color: var(--ink); }
.terminal-os .prompt-bar > .dictation-error { margin-bottom: var(--density-gap); background: var(--lens, var(--panel)); box-shadow: var(--window-shadow); }
.terminal-os .dictation-error-text { flex: 1 1 auto; min-width: 0; overflow-wrap: anywhere; }
.terminal-os .dictation-action { display: inline-flex; align-items: center; justify-content: center; min-height: calc(var(--px) * 30); padding: 0 calc(var(--px) * 12); border: var(--rule); border-color: color-mix(in srgb, var(--ink) 16%, transparent); border-radius: var(--density-radius); background: color-mix(in srgb, var(--ink) 8%, transparent); color: var(--ink); font: inherit; font-weight: 600; cursor: var(--cursor-pointer); touch-action: pan-x pan-y; flex: 0 0 auto; }
.terminal-os .dictation-action:disabled { opacity: 0.6; }
.terminal-os .dictation-dismiss { display: inline-grid; place-items: center; min-width: calc(var(--px) * 28); min-height: calc(var(--px) * 28); border: 0; border-radius: calc(var(--px) * 999); background: transparent; color: var(--muted); font: inherit; cursor: var(--cursor-pointer); touch-action: pan-x pan-y; flex: 0 0 auto; }
@media (max-width: 700px) { .terminal-os .shell .prompt-bar > .dictation-error { margin-bottom: var(--density-gap); } .terminal-os .dictation-action { min-height: var(--touch-target); padding: 0 calc(var(--px) * 16); } .terminal-os .dictation-dismiss { min-width: var(--touch-target); min-height: var(--touch-target); } }
`
warmHeadStyle("dictation-banner", dictationBannerStyles)

export const DictationBanner = memo(function DictationBanner({
  problem,
  actionLabel,
  actionName = "unmute-microphone",
  actionBusy,
  onAction,
  onDismiss,
}: {
  readonly problem: string | null
  readonly actionLabel?: string | undefined
  readonly actionName?: string | undefined
  readonly actionBusy?: boolean | undefined
  readonly onAction?: (() => void) | undefined
  readonly onDismiss: () => void
}) {
  useHeadStyle("dictation-banner", dictationBannerStyles)
  const ownerDocRef = useRef<Document | null>(null)
  // Notify the lazy desktop floating prompt when a dictation/voice notice mounts, changes text, or unmounts so it stays attached and counted in card avoidance.
  useLayoutEffect(() => {
    const doc = ownerDocRef.current ?? (typeof document !== "undefined" ? document : null)
    const view = doc?.defaultView
    if (!doc || !view) return
    const notify = () => {
      const EventCtor = view.Event ?? Event
      doc.dispatchEvent(new EventCtor("chariox:prompt-attachment-layout"))
    }
    notify()
    const raf = typeof view.requestAnimationFrame === "function" ? view.requestAnimationFrame(notify) : 0
    return () => {
      if (raf && typeof view.cancelAnimationFrame === "function") view.cancelAnimationFrame(raf)
      if (typeof view.requestAnimationFrame === "function") view.requestAnimationFrame(notify)
      else notify()
    }
  }, [problem, actionLabel])
  if (!problem) return null
  return (
    <div ref={el => { if (el) ownerDocRef.current = el.ownerDocument }} className="dictation-error" role="alert" data-dictation-problem>
      <span className="dictation-error-text">{problem}</span>
      {actionLabel && onAction ? (
        <OpenArea className="dictation-action" data-action={actionName} disabled={actionBusy} aria-busy={actionBusy || undefined} onMouseDown={event => event.preventDefault()} onPointerDown={event => event.preventDefault()} onClick={onAction}>{actionBusy ? "Unmuting…" : actionLabel}</OpenArea>
      ) : null}
      <ToolbarButton className="dictation-dismiss" data-action="dismiss-dictation-error" label="Dismiss dictation error" onMouseDown={event => event.preventDefault()} onPointerDown={event => event.preventDefault()} onClick={onDismiss}>×</ToolbarButton>
    </div>
  )
})

export default DictationBanner
