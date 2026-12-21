// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The dock's and the agents panel's choices as one device kind's layout section of the person document holds them:
// which apps the dock keeps and in which order (one position key per app, the default dock's apps at their default keys), whether
// the dock is hidden (`dockHidden`), and how the agents panel sits (`panelPinned`, `panelWidth`). A field that is absent, or not of its kind
// (merged from another copy), is the default.
import { defaultDockPosition, type ResolvedPersonDoc } from "@chariox/terminal-domain"

export type LayoutSection = ResolvedPersonDoc["layout"]["desktop"]

export type DockPreferences = {
  /** The kept apps' ids, in the person's order. */
  readonly kept: readonly string[]
  /** Hidden from the top bar: it then slides in over the content while the pointer rests at the left screen edge. */
  readonly hidden: boolean
}

export type AgentsPanelWidth = "compact" | "expanded"
export type AgentsPanelPreferences = {
  /** Only the compact width pins beside the Desktop; the expanded width lies over the content. */
  readonly pinned: boolean
  readonly width: AgentsPanelWidth
}

/** Pinned and compact until the person unpins it (Owner, 12-02): with the Sidebar gone, it is the route to every Room. */
export const defaultAgentsPanel: AgentsPanelPreferences = { pinned: true, width: "compact" }

/** The dock as a layout section holds it, with the key each kept app sits at (its own, or its default key): what a move is placed between. */
export type DockLayout = DockPreferences & { readonly positions: Readonly<Record<string, string>> }

/**
 * The section's dock: its apps and every `fixed` app in key order (an app with no key last, ties by id), ids no app has any more left out;
 * a section with no dock app yet keeps the default dock.
 */
export function dockOf(section: LayoutSection | null, known: readonly string[], defaults: DockPreferences, fixed: readonly string[] = []): DockLayout {
  const hidden = typeof section?.dockHidden === "boolean" ? section.dockHidden : defaults.hidden
  const held = section?.dock.apps ?? {}
  const ids = Object.keys(held).length === 0 ? defaults.kept : [...new Set([...Object.keys(held), ...fixed])]
  const positions: Record<string, string> = {}
  for (const id of ids) {
    const position = held[id]?.position ?? defaultDockPosition(defaults.kept, id)
    if (position !== undefined) positions[id] = position
  }
  const knownSet = new Set(known)
  // A key is letters and digits: "~" sorts an app without one last, and " " a key before the longer keys it starts.
  const kept = ids.filter(id => knownSet.has(id)).map(id => `${positions[id] ?? "~"} ${id}`).sort().map(key => key.slice(key.indexOf(" ") + 1))
  return { kept, hidden, positions }
}

export function agentsPanelOf(section: LayoutSection | null): AgentsPanelPreferences {
  const pinned = section?.panelPinned, width = section?.panelWidth
  return {
    pinned: typeof pinned === "boolean" ? pinned : defaultAgentsPanel.pinned,
    width: width === "compact" || width === "expanded" ? width : defaultAgentsPanel.width,
  }
}
