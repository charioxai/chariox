// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shell-level navigation contexts kept separate from transcript pane components so the initial bundle does not pull pane-activity or tool-display.
import { createContext } from "react"
import type { CallAgentRemedy, KernelId } from "@chariox/terminal-domain"

/** Opens Settings at a kernel's provider accounts, where a person signs a provider in again. */
export const OpenAccountsContext = createContext<((kernelId: KernelId) => void) | null>(null)
/** Opens the settings page that helps a machine's call agent take a call: Wi-Fi, the call agent itself, or its accounts. */
export const OpenCallAgentRemedyContext = createContext<((kernelId: KernelId, remedy: CallAgentRemedy) => void) | null>(null)
/** Opens Settings > Software Update for one machine (row 2135). */
export const OpenSoftwareUpdateContext = createContext<((kernelId: KernelId) => void) | null>(null)
/** Opens the Messages window on a kernel, optionally focused on a specific thread or pre-filled recipient number. */
export const OpenMessagesContext = createContext<((kernelId: KernelId, threadId?: string, peer?: string) => void) | null>(null)
/** Opens the Phone window on a kernel, optionally focused on a specific tab or pre-filling a dial number. */
export const OpenPhoneContext = createContext<((kernelId: KernelId, target?: string, callId?: string) => void) | null>(null)
/** Opens the Contacts window on a kernel, optionally previewing a `.vcf` file path for import. */
export const OpenContactsContext = createContext<((kernelId: KernelId, importPath?: string) => void) | null>(null)
/** What the notice that opens an App knows: the item it is about and the App's name as the notice shows it. */
export interface OpenAppItem {
  readonly itemId?: string | null
  readonly itemData?: unknown
  readonly appName?: string | null
}
/** Opens an installed App window on a kernel, optionally navigating to a specific item; returns false if unavailable. */
export const OpenAppContext = createContext<((kernelId: KernelId, appId: string, item?: OpenAppItem) => boolean | void) | null>(null)
/** Opens an Assistant thread on a kernel by its session id, returning false when no matching assistant is available. */
export const OpenAssistantContext = createContext<((kernelId: KernelId, sessionId: string | null) => boolean | void) | null>(null)
/** Opens the Machines window on the row of a command waiting for room, by its process id. */
export const OpenMachinesRowContext = createContext<((processId: string) => void) | null>(null)
