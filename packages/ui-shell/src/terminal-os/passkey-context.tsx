// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, useContext } from "react"

import type { PasskeyHub } from "./data/passkey-hub.js"

/** The shell's passkey prompts; absent in a shell built without them (tests of a lone window). */
export const PasskeyContext = createContext<PasskeyHub | null>(null)
export const usePasskeyHub = () => useContext(PasskeyContext)
