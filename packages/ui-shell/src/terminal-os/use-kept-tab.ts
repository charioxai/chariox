// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The tab open in a window comes back after a reload of the page. A window that was closed starts on its first tab again.
import { useEffect, useState } from "react"

/** This tab's own storage, or null where the browser does not allow a page to keep anything: every window then starts on its first tab. */
function tabStorage(): Storage | null {
  try { return globalThis.window?.sessionStorage ?? null } catch { return null }
}

/** A reload ends the page without unmounting, so only then a kept tab is still there. */
export function useKeptTab<Tab extends string>(name: string, tabs: readonly Tab[]): readonly [Tab, (tab: Tab) => void] {
  const key = `chariox.tab.${name}`, first = tabs[0]!
  const [tab, setTab] = useState<Tab>(() => tabs.find(known => known === tabStorage()?.getItem(key)) ?? first)
  useEffect(() => { tabStorage()?.setItem(key, tab) }, [key, tab])
  useEffect(() => () => { tabStorage()?.removeItem(key) }, [key])
  return [tab, setTab]
}
