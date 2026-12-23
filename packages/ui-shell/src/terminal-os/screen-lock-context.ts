// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, useContext } from "react"

export const ScreenLockedContext = createContext(false)
export const useScreenLocked = () => useContext(ScreenLockedContext)

/** True when the local device kiosk screen is physically blanked (DPMS Off), even without a PIN lock. */
export const ScreenBlankedContext = createContext(false)
export const useScreenBlanked = () => useContext(ScreenBlankedContext)
