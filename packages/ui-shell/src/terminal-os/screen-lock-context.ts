// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, useContext } from "react"

export const ScreenLockedContext = createContext(false)
export const useScreenLocked = () => useContext(ScreenLockedContext)
