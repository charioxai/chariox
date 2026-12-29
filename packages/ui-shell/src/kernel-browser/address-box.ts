// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// (STAGE-BROWSER-ADDRESS-FLICKER): what the address box shows between Enter and the Tab showing the navigation.
export type SubmittedAddress = { tabId: string | null; from: string; text: string; settled: boolean }
type ShownTab = { tab_id: string; url: string }

const blank = "about:blank"
const committed = (tab: ShownTab | null) => !!tab && tab.url !== "" && tab.url !== blank
const isBlankTarget = (text: string) => /^about:blank$/i.test(text.trim())

export function submittedAddress(tab: ShownTab | null, text: string): SubmittedAddress {
  return { tabId: tab?.tab_id ?? null, from: tab?.url ?? "", text, settled: false }
}

/** The submitted address stays in the box until its Tab shows it: neither the old URL nor the blank loading URL shows in between. */
export function addressText(tab: ShownTab | null, submitted: SubmittedAddress | null): string {
  if (submitted && (submitted.tabId === null || submitted.tabId === tab?.tab_id)) return submitted.text
  return !tab || tab.url === blank ? "" : tab.url
}

/** The submitted address has done its job: the Tab shows a navigation (or the same URL / explicit about:blank after the request ended and Chrome stopped loading), its Tab closed, another Tab is shown, or the request failed. */
export function addressArrived(tab: ShownTab | null, submitted: SubmittedAddress, failed: boolean, loading = false): boolean {
  if (failed) return true
  if (!tab) return submitted.tabId !== null
  if (submitted.tabId !== null && submitted.tabId !== tab.tab_id) return true
  if (submitted.settled && tab.url === blank && isBlankTarget(submitted.text)) return true
  return committed(tab) && (tab.url !== submitted.from || (submitted.settled && !loading))
}
