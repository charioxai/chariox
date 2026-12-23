// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, useContext, type ReactNode } from "react"
import type { DataStore } from "@chariox/terminal-domain"

const DataContext = createContext<DataStore | null>(null)

export type ActionFailureNotifier = (message: string) => void

const ActionNoticeContext = createContext<ActionFailureNotifier | null>(null)

/** The shell's data layer, for the windows below it. */
export function DataProvider({ store, children }: { readonly store: DataStore; readonly children: ReactNode }) {
  return <DataContext.Provider value={store}>{children}</DataContext.Provider>
}

/** The shell's user-action failure notice sink (Row 670 / UI Rule 1): surfaces rollback reasons in the single shell Toast. */
export function ActionNoticeProvider({ notify, children }: { readonly notify: ActionFailureNotifier; readonly children: ReactNode }) {
  return <ActionNoticeContext.Provider value={notify}>{children}</ActionNoticeContext.Provider>
}

export function useOptionalDataStore(): DataStore | null {
  return useContext(DataContext)
}

export function useDataStore(): DataStore {
  const store = useContext(DataContext)
  if (!store) throw new Error("No data layer here: wrap the window in a DataProvider.")
  return store
}

export function useActionFailureNotice(): ActionFailureNotifier | null {
  return useContext(ActionNoticeContext)
}
