// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Developer tool: which carrier serves each kernel link (the direct channel or the relay), and a per-browser
// choice between Auto, Direct only and Relay only. It is opened with one function key and has no menu entry.

/** F12 belongs to the browser's own developer tools; F8 has no browser or desktop binding to shadow. */
export const LINK_DEVELOPER_TOOL_KEY = "F8"

import type { CarrierMode, LinkCarrier } from "@chariox/ui-web-platform/link-carriers"
export type { CarrierMode, LinkCarrier, LinkCarriers } from "@chariox/ui-web-platform/link-carriers"
export const carrierModes: readonly { readonly mode: CarrierMode; readonly label: string }[] = [
  { mode: "auto", label: "Auto" }, { mode: "direct", label: "Direct only" }, { mode: "relay", label: "Relay only" },
]

export function isLinkDeveloperToolKey(event: Pick<KeyboardEvent, "key" | "repeat" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey">): boolean {
  return event.key === LINK_DEVELOPER_TOOL_KEY && !event.repeat && !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey
}

export const carrierLabel: Record<LinkCarrier["carrier"], string> = { direct: "Direct", relay: "Relay", blocked: "Relay (direct blocked)", none: "Relay (no direct link offered)", down: "Not connected (Direct only)" }
