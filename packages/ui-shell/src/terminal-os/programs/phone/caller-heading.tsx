// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ContactAvatar } from "../contacts/contact-avatar.js"
import { contactAvatarStyles } from "../contacts/contacts-styles.js"
import { Icon } from "../../icon.js"
import { useHeadStyle, warmHeadStyle } from "../../head-style.js"
import { memo, useEffect, useLayoutEffect, useRef } from "react"
import { formatDialNumber } from "@chariox/terminal-domain/phone"

export const displayParty = (contactName: string | null | undefined, number: string | null | undefined) =>
  contactName?.trim() || (number && formatDialNumber(number)) || "Unknown caller"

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

const shell = ".terminal-os[data-look] .shell"
const lockedCall = ".terminal-os[data-look] > dialog.call-layer"
export const conversationMaterial = `
${lockedCall} :is(.phone-incall-primary,.incoming-call-screen-actions):not(.phone-conversation-actions) > button,
${shell} :is(.phone-incall-primary,.incoming-call-screen-actions):not(.phone-conversation-actions) > button {
  min-height: calc(56 * var(--px));
  height: auto;
  justify-content: center;
}
${lockedCall} .button-success[data-solid=true],
${shell} :is(.phone-window,.call-layer) .button-success[data-solid=true] {
  background: var(--call-accept-fill);
  color: var(--call-action-label);
}
/* A full-screen conversation interrupts any other activity. Put the opaque
   wallpaper behind the frost so that activity never shows through. */
${lockedCall}[open]::backdrop,
${shell} dialog.call-layer[open]::backdrop { background: var(--wall), var(--desktop); }
${lockedCall}[open],
${shell} dialog.call-layer[open] {
  background: var(--glass);
  border-radius: 0;
  box-shadow: none !important;
}
${lockedCall},
${shell} .call-layer { --muted: var(--glass-secondary); }
`

const conversationStyles = `
${contactAvatarStyles}
.terminal-os .phone-incall > .contacts-avatar { justify-self: center; }
.terminal-os dialog.call-layer :is(.phone-incall, [data-agent-call-fullscreen]) .phone-conversation-actions,
.terminal-os .shell :is(.phone-incall, [data-agent-call-fullscreen]) .phone-conversation-actions {
  display: flex; align-items: center; justify-content: center; gap: calc(var(--px) * 24);
}
.terminal-os dialog.call-layer :is(.phone-incall, [data-agent-call-fullscreen]) .phone-conversation-actions > button.button-danger[data-solid=true],
.terminal-os .shell :is(.phone-incall, [data-agent-call-fullscreen]) .phone-conversation-actions > button.button-danger[data-solid=true] {
  flex: none; width: calc(68 * var(--px)); height: calc(68 * var(--px)); min-height: calc(68 * var(--px)); padding: 0;
  display: grid; place-items: center; border-radius: 50%; corner-shape: round;
}
.terminal-os .phone-conversation-actions .icon-phone {
  transform: rotate(135deg); width: calc(30 * var(--px)); height: calc(30 * var(--px));
}
.terminal-os dialog.call-layer :is(.phone-incall, [data-agent-call-fullscreen]) .phone-conversation-actions > button.button-inverted,
.terminal-os .shell :is(.phone-incall, [data-agent-call-fullscreen]) .phone-conversation-actions > button.button-inverted {
  flex: none; width: auto; height: calc(68 * var(--px)); min-height: calc(68 * var(--px)); padding-inline: calc(24 * var(--px)); border-radius: calc(999 * var(--px)); corner-shape: round;
}
`
warmHeadStyle("phone-conversation", conversationStyles)

export const CallerAvatar = memo(function CallerAvatar({ name, photo }: { readonly name: string | null | undefined; readonly photo?: string | null | undefined }) {
  useHeadStyle("phone-conversation", conversationStyles)
  return (
    <ContactAvatar size="lg" contact={{ name: name ?? "", phones: [], emails: [], ...(photo && { photo_data_url: photo }) }} />
  )
})

export const HangUpButton = memo(function HangUpButton({ busy, onHangup }: { readonly busy: boolean; readonly onHangup: () => void }) {
  return (
    <button
      type="button"
      className="button-danger"
      data-solid="true"
      data-choice-id="hangup"
      data-action="phone-hangup"
      aria-label="Hang up"
      disabled={busy}
      onClick={onHangup}
    >
      <Icon name="phone" />
    </button>
  )
})
