// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lets a pending Room pane cancel the machine setup it is waiting on without prop drilling.
import { createContext, useContext } from "react"

export type CancelCreatingMachine = (creatingId: string) => Promise<boolean>

export const CreatingMachineContext = createContext<CancelCreatingMachine | null>(null)
export const useCancelCreatingMachine = () => useContext(CreatingMachineContext)
