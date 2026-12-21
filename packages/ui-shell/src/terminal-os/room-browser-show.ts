// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
interface ShownBrowser { readonly tabs: readonly { readonly tab_id: string }[]; refreshWindowAccess(): Promise<void>; showTab(tabId: string): Promise<unknown> }

/** Shows a tab once the kernel lists it. A superseded or unmounted request stops after the await it was in, so a slow
 * refresh can never take the view (and Chrome's selection) back from the newer request. */
export async function showListedTab(browser: ShownBrowser, tabId: string, live: () => boolean, retryMs = 200): Promise<void> {
  for (let attempt = 0; live() && attempt < 30; attempt++) {
    await browser.refreshWindowAccess()
    if (!live()) return
    if (browser.tabs.some(tab => tab.tab_id === tabId)) { await browser.showTab(tabId); return }
    await new Promise(resolve => setTimeout(resolve, retryMs))
  }
}
