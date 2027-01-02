// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../../design-system/ActionButton.js"
import { ContactAvatar } from "../contacts/contact-avatar.js"
import { contactAvatarStyles } from "../contacts/contacts-styles.js"
import { Icon } from "../../icon.js"
import { useHeadStyle, warmHeadStyle } from "../../head-style.js"
import { memo, useEffect, useLayoutEffect, useRef } from "react"
import type { CallSnapshot } from "@chariox/terminal-domain"
import { formatDialNumber } from "@chariox/terminal-domain/phone"

export const displayParty = (contactName: string | null | undefined, number: string | null | undefined) =>
  contactName?.trim() || (number && formatDialNumber(number)) || "Unknown caller"

/** The mute button says whom it silences: the agent while it talks for the person, else the person's own microphone. */
export const muteLabel = ({ handler, muted }: Pick<CallSnapshot, "handler" | "muted">) =>
  handler.kind === "agent" || handler.kind === "message_taker"
    ? muted ? "Agent muted" : "Mute agent"
    : muted ? "Muted" : "Mute"

/** Fit the name to the visible screen after zoom, resizing or a change of caller. */
export const CallerHeading = memo(function CallerHeading({ name, number }: { readonly name: string; readonly number?: string | null | undefined }) {
  const ref = useRef<HTMLHeadingElement>(null)
  const lastFitRef = useRef<{ readonly name: string; readonly width: number } | null>(null)
  const fitRef = useRef<() => void>(() => {})
  fitRef.current = () => {
    const heading = ref.current
    if (!heading || heading.closest("[hidden]")) return
    const width = heading.clientWidth
    if (!width) return
    if (lastFitRef.current && lastFitRef.current.name === name && lastFitRef.current.width === width) return
    lastFitRef.current = { name, width }
    if (heading.style.getPropertyValue("--caller-scale")) heading.style.removeProperty("--caller-scale")
    if (heading.scrollWidth > width) {
      const scale = Math.max(1, 2 * (width - 1) / heading.scrollWidth)
      heading.style.setProperty("--caller-scale", String(scale))
    }
  }
  useLayoutEffect(() => { fitRef.current() }, [name])
  useEffect(() => {
    const heading = ref.current
    const ObserverCtor = heading?.ownerDocument.defaultView?.ResizeObserver ?? (typeof ResizeObserver === "function" ? ResizeObserver : null)
    if (!heading || !ObserverCtor) return
    const observer = new ObserverCtor(() => { fitRef.current() })
    observer.observe(heading)
    return () => observer.disconnect()
  }, [])
  const formatted = number && formatDialNumber(number)
  return <>
    <h2 ref={ref} className="incoming-call-screen-caller">{name}</h2>
    {formatted && formatted !== name && number !== name ? <small dir="ltr">{formatted}</small> : null}
  </>
})

const shell = ".terminal-os[data-look] :is(.shell, .call-layer)"
// Locked phone mounts dialog.call-layer directly under .terminal-os (outside .shell), so every call-screen rule matches both.
const callSurface = ":is(.shell .phone-incall, .call-layer .phone-incall, .shell [data-agent-call-fullscreen], .call-layer[data-agent-call-fullscreen])"
export const conversationMaterial = `
.terminal-os .incoming-call-screen-caller + small { font-variant-numeric: tabular-nums; }
${shell} :is(.phone-incall-primary,.incoming-call-screen-actions):not(.phone-conversation-actions) > button {
  min-height: calc(56 * var(--px));
  height: auto;
  justify-content: center;
  border-radius: calc(var(--density-radius) * 1.5);
  corner-shape: round;
}
.terminal-os[data-look] :is(.shell .phone-window, .shell .call-layer, .call-layer) .button-success[data-solid=true] {
  background: var(--call-accept-fill);
  color: var(--call-action-label);
}
/* A full-screen conversation interrupts any other activity. Paint every call
   screen (ringing and active, open and locked) with the shared paper ground. */
.terminal-os[data-look] :is(.shell dialog.call-layer, dialog.call-layer)[open]::backdrop { background: var(--wall), var(--desktop); }
.terminal-os[data-look] :is(.shell dialog.call-layer, dialog.call-layer)[open] {
  background: var(--paper);
  border-radius: 0;
  border: 0;
  box-shadow: none !important;
  backdrop-filter: none;
}
.terminal-os[data-look] :is(.shell .call-layer, .call-layer) { --muted: var(--glass-secondary); }
.terminal-os[data-look] :is(.shell .call-layer, .call-layer) :is(.incoming-call-screen-badge, .incoming-call-screen-actions > button.button-secondary:not(:hover, :focus, [aria-pressed=true])) {
  background: var(--card-glass);
  border-color: var(--edge);
}
`

/* Both pages of a call, the person's part and the agent's, have the same buttons in the same places: a finger never
   lands on Hang up by habit. */
const conversationStyles = `
${contactAvatarStyles}
.terminal-os .phone-incall-controls { width: 100%; max-width: calc(var(--px) * 360); margin-inline: auto; display: grid; justify-items: center; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: calc(var(--px) * 10); }
.terminal-os .phone-control-btn {
  position: relative; display: grid; place-items: center;
  width: min(100%, calc(var(--px) * 76)); aspect-ratio: 1; padding: 0; margin-bottom: calc(1.5em + var(--density-gap));
  border: var(--rule); background: var(--panel); color: var(--ink); font: inherit; cursor: var(--cursor-pointer);
}
.terminal-os ${callSurface} .phone-incall-controls .phone-control-btn { border-radius: 50%; corner-shape: round; }
.terminal-os .phone-control-btn > span {
  position: absolute; top: calc(100% + var(--density-gap)); left: 50%; transform: translateX(-50%);
  color: var(--ink); line-height: 1.5; white-space: nowrap;
}
.terminal-os .phone-control-btn:hover:not(:disabled, [aria-pressed="true"]) { background: var(--surface-hover); }
.terminal-os .phone-control-btn[aria-pressed="true"] { border-color: var(--accent); background: var(--accent); color: var(--action-label); }
.terminal-os .phone-control-btn:focus-visible { outline: calc(var(--px) * 2) solid var(--pane-focus-border); outline-offset: var(--px); }
@media (max-width: 700px) { .terminal-os .phone-control-btn .icon { width: calc(28 * var(--px)); height: calc(28 * var(--px)); } }
.terminal-os :is(.shell dialog, dialog)[data-agent-call-fullscreen] { container: conversation / size; }
@container conversation (max-height: 700px) { .terminal-os .phone-control-btn { width: calc(56 * var(--px)); } .terminal-os [data-agent-call-fullscreen] .incoming-call-screen-top { gap: var(--density-gap); } .terminal-os [data-agent-call-fullscreen] .incoming-call-screen-head { gap: calc(4 * var(--px)); } }
.terminal-os .phone-incall > :is(.phone-hand-over, .call-agent-why) { width: 100%; max-width: calc(var(--px) * 360); margin-inline: auto; }
.terminal-os :is(.phone-incall[data-locked="true"], [data-agent-call-fullscreen]) .phone-incall-controls > [data-action="phone-speaker"] { grid-column: 3; }
.terminal-os .phone-control-btn:disabled:not([aria-busy="true"]) { opacity: 0.5; cursor: var(--cursor-default); }
@keyframes phone-control-spin { from { transform: rotate(0deg); } to { transform: rotate(1turn); } }
.terminal-os .phone-control-btn[aria-busy="true"] { cursor: var(--cursor-progress); }
.terminal-os .phone-control-btn[aria-busy="true"] > .icon { opacity: 0.55; }
.terminal-os .phone-control-btn[aria-busy="true"]::after {
  content: ""; position: absolute; inset: calc(var(--px) * -3); border-radius: 50%;
  border: calc(var(--px) * 2.5) solid color-mix(in srgb, var(--accent) 22%, transparent);
  border-top-color: var(--accent); pointer-events: none;
  animation: phone-control-spin calc(var(--ms) * 900) linear infinite; will-change: transform;
}
.terminal-os[data-look] ${callSurface} .phone-control-btn:not(:hover:enabled, :active, [aria-pressed=true]) { background: var(--card-glass); border-color: var(--edge); box-shadow: var(--glass-shine-top) !important; }
.terminal-os .phone-incall > .contacts-avatar { justify-self: center; }
.terminal-os ${callSurface} .phone-conversation-actions {
  width: 100%; max-width: calc(var(--px) * 360); margin-inline: auto;
  display: grid; grid-template-columns: minmax(0, 1fr) calc(68 * var(--px)); align-items: center; gap: calc(var(--px) * 24);
}
.terminal-os ${callSurface} .phone-conversation-actions > button.button-danger[data-solid=true] {
  position: relative; grid-column: 2; width: calc(68 * var(--px)); height: calc(68 * var(--px)); min-height: calc(68 * var(--px)); padding: 0;
  display: grid; place-items: center; border-radius: 50%; corner-shape: round;
}
.terminal-os ${callSurface} .phone-conversation-actions > button.button-danger[data-solid=true][aria-busy="true"] { opacity: 1; cursor: var(--cursor-progress); }
.terminal-os ${callSurface} .phone-conversation-actions > button.button-danger[data-solid=true][aria-busy="true"] > .icon { opacity: 0.55; }
.terminal-os ${callSurface} .phone-conversation-actions > button.button-danger[data-solid=true][aria-busy="true"]::after {
  content: ""; position: absolute; inset: calc(var(--px) * -3); border-radius: 50%;
  border: calc(var(--px) * 2.5) solid color-mix(in srgb, var(--danger) 24%, transparent);
  border-top-color: var(--danger); pointer-events: none;
  animation: phone-control-spin calc(var(--ms) * 900) linear infinite; will-change: transform;
}
@media (prefers-reduced-motion: reduce) {
  .terminal-os .phone-control-btn[aria-busy="true"]::after { animation: none; border-color: var(--accent); }
  .terminal-os ${callSurface} .phone-conversation-actions > button.button-danger[data-solid=true][aria-busy="true"]::after { animation: none; border-color: var(--danger); }
}
.terminal-os ${callSurface} .phone-conversation-actions > button.button-danger[data-solid=true] .icon-phone {
  transform: rotate(135deg); width: calc(19 * var(--px)); height: calc(19 * var(--px));
}
@media (max-width: 700px) {
  .terminal-os ${callSurface} .phone-conversation-actions > button.button-danger[data-solid=true] .icon-phone {
    width: calc(28 * var(--px)); height: calc(28 * var(--px));
  }
}
.terminal-os ${callSurface} .phone-conversation-actions > button.button-secondary,
.terminal-os ${callSurface} .phone-conversation-actions > button.button-inverted {
  width: 100%; height: calc(68 * var(--px)); min-height: calc(68 * var(--px)); padding-inline: calc(12 * var(--px)); justify-content: center; border-radius: calc(999 * var(--px)); corner-shape: round;
}
`
warmHeadStyle("phone-conversation", conversationStyles)

export const CallerAvatar = memo(function CallerAvatar({ name, photo }: { readonly name: string | null | undefined; readonly photo?: string | null | undefined }) {
  useHeadStyle("phone-conversation", conversationStyles)
  return (
    <ContactAvatar size="lg" contact={{ name: name ?? "", phones: [], emails: [], ...(photo && { photo }) }} />
  )
})

export const HangUpButton = memo(function HangUpButton({
  busy,
  onHangup,
}: {
  readonly busy: boolean
  readonly onHangup: () => void
}) {
  return (
    <ActionButton
      kind="danger"
      data-solid="true"
      data-choice-id="hangup"
      data-action="phone-hangup"
      aria-label="Hang up"
      aria-busy={busy || undefined}
      disabled={busy}
      onClick={onHangup}
    >
      <Icon name="phone" />
    </ActionButton>
  )
})
