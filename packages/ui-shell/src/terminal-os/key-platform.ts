// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The OS whose keys the shell listens for and draws. It is read once when the shell starts.
import { createContext, useContext } from "react"
import { detectKeyPlatform, type KeyPlatform } from "@chariox/terminal-os-model"

export const KeyPlatformContext = createContext<KeyPlatform>("mac")
export const useKeyPlatform = () => useContext(KeyPlatformContext)

export function browserKeyPlatform(view: Window): KeyPlatform {
  const facts = view.navigator as Navigator & { readonly userAgentData?: { readonly platform?: string } }
  return detectKeyPlatform({ platform: facts.platform, userAgent: facts.userAgent, ...(facts.userAgentData?.platform ? { userAgentDataPlatform: facts.userAgentData.platform } : {}) })
}
