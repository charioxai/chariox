// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { browserShowTabMinimumProtocol } from "@chariox/kernel-transport/multidomain-protocol"

/**
 * Rows 497/489: the kernel's Chrome has ONE window, which shows one Tab. Only that Tab's canvas, video and PDF viewer reach a
 * viewer as region video; any other Tab's show as once-a-second stills, or black for a playing video or a PDF. So the
 * person's own surface claims the window: a Tab they pick in a Browser's tab row, the page they point at in a Browser, a
 * card they open or point at. The last one wins; a card and a Browser on two different Tabs cannot both have video.
 * Only a person's action claims: a card the agent raises claims nothing until the person opens it. This is protocol
 * 986's show_tab, as a card's Show tab is today.
 */
type ShowClient = { readonly localDaemonProtocolVersion?: number; send<T>(request: unknown, options?: { timeoutMs?: number; retryOnTimeout?: boolean }): Promise<T> }

// The Tab the person last chose (kept when a send is refused: a restarting kernel answers later), and the last claim sent.
// Tab ids are unique across kernels and restarts, so one record serves every surface.
let intent: { tab: string; generation: number } | null = null
let claimed: { tab: string; generation: number; at: number } | null = null
// What the person had chosen before a card they opened took the window: it goes back there when the card closes.
let beforeCard: { tab: string; generation: number; forTab: string } | null = null
// A repeated point at the same surface sends nothing; after this long it is sent again (Chrome's window may have moved).
const REPEAT_MS = 5000

/** The Tab this page last claimed (for a surface that re-attaches after a reload: it claims again only if it was last). */
export const claimedForeground = (): string | null => intent?.tab ?? null

/** Claim the window for `tabId`. `deliberate`: an open or a pick (always sent); otherwise a point (sent only when another
 * Tab was claimed last, or a while ago). Resolves with any `active_tab_id` reported by the kernel; a refusal is left to the next state read. */
export async function claimForeground(client: ShowClient | null | undefined, tabId: string, generation: number, deliberate = false, now = Date.now()): Promise<string | null | undefined> {
  if (!client || (client.localDaemonProtocolVersion ?? 0) < browserShowTabMinimumProtocol) return undefined
  intent = { tab: tabId, generation }
  if (!deliberate && claimed?.tab === tabId && claimed.generation === generation && now - claimed.at < REPEAT_MS) return undefined
  const sent = { tab: tabId, generation, at: now }
  claimed = sent
  try {
    const reply = await client.send<{ Error?: unknown; KernelBrowser?: { result?: { active_tab_id?: string | null } } } | undefined>({ KernelBrowser: { command: { op: "show_tab", tab_id: tabId, generation } } }, { timeoutMs: 8000, retryOnTimeout: false })
    if (reply?.Error && claimed === sent) claimed = null
    const active = reply?.KernelBrowser?.result?.active_tab_id
    return typeof active === "string" ? active : active === null ? null : undefined
  } catch { if (claimed === sent) claimed = null; return undefined }
}

/** Test seam. */
/** A card the person opens is about to claim the window: remember their previous choice (another Tab) to give it back. */
export function rememberBeforeCard(tabId: string): void {
  if (intent?.tab === tabId && beforeCard?.forTab === tabId) return
  beforeCard = intent && intent.tab !== tabId ? { ...intent, forTab: tabId } : null
}

/** The card closed (done, cancelled, or its view shut): the window goes back to the person's previous choice, unless they
 * chose something else since. `tabs` are the Tabs the card showed (its page, and a popup it followed): the person's choice
 * of any of them is the card's own. A Tab that is gone is refused by the kernel, and what Chrome shows now stays. */
export async function restoreAfterCard(client: ShowClient | null | undefined, tabs: string | readonly string[]): Promise<void> {
  const owns = (tab: string) => typeof tabs === "string" ? tab === tabs : tabs.includes(tab)
  const back = beforeCard
  if (!back) return
  if (intent && owns(intent.tab)) {
    beforeCard = null
    await claimForeground(client, back.tab, back.generation, true)
  } else if (owns(back.forTab)) {
    beforeCard = null
  }
}

/** The card hands its Tab to a full Browser view (Open full tab): the person goes on with that Tab, so nothing is given back. */
export function keepCardForeground(): void { beforeCard = null }

export function resetForegroundClaim(): void { claimed = null; intent = null; beforeCard = null }
