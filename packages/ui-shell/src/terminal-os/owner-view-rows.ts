// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export type OwnerViewRows = { readonly navigator: readonly string[]; readonly settings: readonly string[] }

export const ownerViewSurface = "[data-owner-view-surface]"

function isNearSurface(node: Node | null, ElementCtor: typeof Element): boolean {
  const element = node instanceof ElementCtor ? node : node?.parentElement ?? null
  return Boolean(element?.closest(ownerViewSurface) || element?.querySelector(ownerViewSurface))
}

function carriesSurface(node: Node, ElementCtor: typeof Element): boolean {
  return node instanceof ElementCtor && (node.matches(ownerViewSurface) || node.querySelector(ownerViewSurface) !== null)
}

/**
 * Whether a batch of DOM changes touches a supported surface and so can change what the owner view shows. A change inside a surface counts, and so does
 * a surface being added or removed: removing the last window of a surface leaves its parent outside every surface, so the removed subtree is read too.
 */
export function ownerViewMutationNeedsPublish(records: readonly MutationRecord[], view: { readonly Element: typeof Element }): boolean {
  const ElementCtor = view.Element
  for (let i = 0; i < records.length; i++) {
    const record = records[i]!
    if (isNearSurface(record.target, ElementCtor)) return true
    const removed = record.removedNodes
    for (let j = 0; j < removed.length; j++) {
      if (carriesSurface(removed[j]!, ElementCtor)) return true
    }
  }
  return false
}
const privateRegion = '[hidden], [inert], [aria-hidden="true"], input, textarea, [contenteditable], iframe'

function collectSurfaceRows(host: HTMLElement, surface: keyof OwnerViewRows, visible: (row: HTMLElement) => boolean): string[] {
  const nodes = host.querySelectorAll<HTMLElement>(`[data-owner-view-surface="${surface}"] [data-owner-view-row]`)
  const out: string[] = []
  for (let i = 0; i < nodes.length; i++) {
    const row = nodes[i]!
    if (row.childElementCount !== 0 || row.closest(privateRegion) || !visible(row)) continue
    const text = row.textContent?.trim()
    if (text) out.push(text)
  }
  return out
}

/** Only labels deliberately included by a supported Web surface can become agent data. */
export function ownerViewRows(host: HTMLElement, visible = rowVisible): OwnerViewRows {
  return {
    navigator: collectSurfaceRows(host, "navigator", visible),
    settings: collectSurfaceRows(host, "settings", visible),
  }
}

function rowVisible(row: HTMLElement): boolean {
  return row.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })
}

/** The kernels this tab may publish its view to: an agent is watching and the view is unbound or bound to this very tab. A pop-out, with its own tab id, is neither. */
export function ownerViewTargets<TKernel extends string, TStatus extends { readonly watchers: readonly unknown[]; readonly tabId: string | null }>(
  kernels: readonly TKernel[], byKernel: ReadonlyMap<TKernel, TStatus>, tabId: string,
): Array<{ readonly kernelId: TKernel; readonly status: TStatus }> {
  const out: Array<{ readonly kernelId: TKernel; readonly status: TStatus }> = []
  for (let i = 0; i < kernels.length; i++) {
    const kernelId = kernels[i]!
    const status = byKernel.get(kernelId)
    if (status?.watchers.length && (status.tabId === null || status.tabId === tabId)) {
      out.push({ kernelId, status })
    }
  }
  return out
}
