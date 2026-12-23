// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What Customize lists: Everything (the registry's global tokens) and each service the registry has, every
// token in one group of its node under a label written for people; the token's name is the row's sub text and its registry description
// the tooltip. Only the appearance editor's chunk imports this.
import { lookKit, type ServiceId, type Token } from "@chariox/terminal-os-model"

export type CustomizeNodeId = "everything" | ServiceId

export interface CustomizeNode {
  readonly id: CustomizeNodeId
  readonly label: string
  readonly icon: string
  readonly groups: readonly { readonly label: string; readonly tokens: readonly { readonly token: Token; readonly label: string }[] }[]
}

type Groups = readonly (readonly [string, Readonly<Record<string, string>>])[]

const everything: Groups = [
  ["Type", { "ui-font": "Font", "serif-font": "Heading font", "mono-font": "Key font", "ui-text": "Text size", "ui-text-small": "Sub text size" }],
  ["Colours", {
    accent: "Accent", ink: "Text", muted: "Secondary text", paper: "Page background", panel: "Window and panel background", desktop: "Desktop colour",
    line: "Lines and borders", "on-accent": "Text on the accent", "action-fill": "Primary button", "action-label": "Primary button text",
    "surface-selected": "Selected row", "surface-hover": "Row under the pointer", "accent-soft": "Soft accent", chrome: "Top bar", "frame-surface": "Window frame",
    "window-header-surface": "Window header", room: "Room background", "room-panel": "Room side panel", page: "Behind the shell", text: "Text behind the shell",
    "status-idle": "Idle agent", "status-unread": "Unread agent", "status-waiting": "Waiting agent", warning: "Warnings", danger: "Errors",
    "call-accept-fill": "Answer call button", "call-decline-fill": "Decline call button", "call-action-label": "Call button text", "danger-fill": "Destructive button", "danger-label": "Destructive button text",
    "terminal-prompt": "Prompt mark", pink: "Pill", "pink-strong": "Pill, strong", "pink-soft": "Pill background",
  }],
  ["Corners and lines", { "density-radius": "Corners of rows and controls", "agent-pane-radius": "Agent pane corners", "tooltip-radius": "Tooltip corners", rule: "Divider line", "window-shadow": "Window shadow" }],
  ["Sizes", {
    "top-h": "Top bar height", "system-row-h": "System row height", "prompt-h": "Prompt bar height", "prompt-overlay-extra": "Prompt overlay, extra height",
    "density-row": "Row height", "density-row-compact": "Compact row height", "density-pad-block": "Row padding, vertical", "density-pad-inline": "Row padding, horizontal",
    "density-gap": "Gap in a row", "nav-section-height": "Section title height", "nav-icon-size": "Icon size", "nav-compact-icon-size": "Compact icon size",
    "room-panel-w": "Room side panel width", "workflow-panel-w": "Workflows side panel width", "workflow-settings-width": "Workflow settings width",
    "tooltip-offset": "Tooltip distance", "tooltip-pad-block": "Tooltip padding, vertical", "tooltip-pad-inline": "Tooltip padding, horizontal",
    "text-fade-width": "Fade at cut-off text", "overlay-scrollbar-gutter": "Scrollbar room",
  }],
  ["Motion", { "desk-slide-duration": "Desk slide" }],
]

const serviceGroups: Readonly<Record<ServiceId, { readonly label: string; readonly icon: string; readonly groups: Groups }>> = {
  panes: { label: "Panes", icon: "panel", groups: [
    ["Surfaces", { "pane-surface": "Pane background", "pane-terminal-surface": "Terminal background", "pane-active-surface": "Active pane", "pane-active-header-surface": "Active pane header", "pane-focus-border": "Focused pane border", "pane-prompt-surface": "Prompt area" }],
    ["Code", { "pane-keyword": "Keywords", "pane-string": "Strings", "pane-number": "Numbers", "pane-type": "Types", "pane-comment": "Comments", "pane-link": "Links", "pane-added": "Added lines", "pane-removed": "Removed lines" }],
    ["Terminal colours", { "pane-ansi-black": "Black", "pane-ansi-red": "Red", "pane-ansi-green": "Green", "pane-ansi-yellow": "Yellow", "pane-ansi-blue": "Blue", "pane-ansi-magenta": "Magenta", "pane-ansi-cyan": "Cyan", "pane-ansi-white": "White" }],
    ["Active pane shadow", { "pane-active-shadow-deep": "Deep shadow", "pane-active-shadow-side": "Side shadow", "pane-active-shadow-lift": "Lift", "pane-active-shadow-edge": "Edge line" }],
  ] },
  "agent-pane": { label: "Agent pane", icon: "agent", groups: [
    ["Type", { "ap-text": "Reading text", "ap-small": "Work text", "ap-meta": "Details text", "ap-code-size": "Code", "ap-chrome": "Frame text", "ap-chrome-small": "Smallest text", "ap-kind": "Work kind label" }],
    ["Spacing", { "ap-gap": "Space between blocks", "ap-gap-small": "Space between lines", "ap-icon": "Icon size" }],
    ["Motion", { "ap-shimmer-duration": "Running line shimmer" }],
  ] },
}

const tokenLabels = new Map<string, string>()

const node = (id: CustomizeNodeId, label: string, icon: string, groups: Groups): CustomizeNode => ({
  id, label, icon,
  groups: groups.map(([group, labels]) => ({ label: group, tokens: Object.entries(labels).map(([name, label]) => {
    const token = lookKit.tokenByName(name)
    if (!token) throw new Error(`Customize lists --${name}, which is not a registry token`)
    if (!tokenLabels.has(name)) tokenLabels.set(name, label)
    return { token, label }
  }) })),
})

/** Everything, then the registry's services in its order. */
export const customizeNodes: readonly CustomizeNode[] = [
  node("everything", "Everything", "layers", everything),
  ...(Object.keys(lookKit.services) as ServiceId[]).map(id => node(id, serviceGroups[id].label, serviceGroups[id].icon, serviceGroups[id].groups)),
]

export const nodeOf = (token: Token): CustomizeNodeId => token.service ?? "everything"

/** A token's row label, for the Undo row's list. */
export function tokenLabel(name: string): string {
  return tokenLabels.get(name) ?? name
}
