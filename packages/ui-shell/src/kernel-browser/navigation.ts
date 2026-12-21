// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** sidebar context toggles do not change the main view. Session
 * selection and actual route navigation do, even when Browser covers that view. */
export function bindBrowserNavigation(close: () => void, doc: Document = document): () => void {
  const click = (event: MouseEvent) => {
    if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
    const target = event.target as Element | null
    if (!target?.closest || target.closest(':disabled, [aria-disabled="true"]')) return
    const destination = target.closest('[data-sidebar-session-open], [data-waiting-session-id], [data-session-agent-focus], [data-session-picker-session-id], [data-session-picker-external-id], [data-session-workflow-open], [data-workflow-sidebar-workflow], [data-sidebar-create-session], a[data-route], [data-route-home]')
    const context = target.closest<HTMLElement>('[data-app-sidebar-item]')?.dataset.appSidebarItem
    if (destination || context === 'settings' || context === 'slices') close()
  }
  doc.addEventListener('click', click, true)
  doc.defaultView?.addEventListener('popstate', close)
  return () => { doc.removeEventListener('click', click, true); doc.defaultView?.removeEventListener('popstate', close) }
}
