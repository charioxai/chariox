// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, type ComponentType, type ReactNode } from "react"
import type { AgentRef, KernelId, Navigator, NewRoomOptions, NewRoomPicks, OutlineKernel, RoomBanner } from "@chariox/terminal-domain"
import type { CreatingRoom, CreatingMachineProgress } from "@chariox/terminal-os-model"
import type { CreatingRooms } from "./prompt-bar.js"

export interface PendingMachinePlan { readonly label: string }
export interface PreparedProject {
  readonly kernelId: string
  readonly projectId: string
  readonly projectName: string
  readonly workspacePath: string
}

export interface MachineRoomDraft {
  readonly kernel: KernelId | null
  readonly alias: string
  readonly agentName: string
  readonly picks: NewRoomPicks
  readonly projectName: string | null
  readonly agentPreview: Pick<CreatingRoom, "provider" | "model" | "effort" | "mode" | "permission">
  /** The creation draft key that holds this launch's prompt and any in-flight attachments, kept separate from newRoomDraftId so reopening New Room cannot overwrite another draft. */
  readonly draftId?: string
}

export interface MachineSetupActions {
  readonly keepQuestion?: string
  /** Opens the new-machine setup sheet for the Room being set up here, when a machine is available. */
  readonly openSheet?: (setup: NewMachineSetup) => void
  /** The managed machine configured in the sheet and waiting for Create Room, or null when using an existing kernel. */
  readonly pendingMachine?: PendingMachinePlan | null
  /** Clears the pending new machine when the person switches back to an existing kernel. */
  readonly clearPendingMachine?: () => void
  /** Refusal message from the last machine launch attempt, shown back in New Room. */
  readonly refusal?: { readonly message: string } | null
  /** Name of an unfinished machine left running after a failed attempt, if any. */
  readonly unfinishedMachine?: () => string | null
  /** Deletes or keeps an unfinished machine left running after a failed attempt. */
  readonly leaveUnfinished?: (machine: "delete" | "keep") => Promise<boolean>
  /** True while another managed machine Room launch is already in progress. */
  readonly busy?: boolean
  /** Unconfirmed CreateSession outcomes on resumed saved-image machines for this draft, guarding same-environment/same-kernel retries (each confirmation authorizes one attempt) while preserving each saved machine. */
  readonly ambiguousSavedImages?: readonly { readonly environmentId: string; readonly kernelId: KernelId; readonly name: string }[]
  readonly beginMachineRoom?: (plan: PendingMachinePlan, draft: MachineRoomDraft) => void
}
/** What the Room being set up tells the sheet: the machine it is on, its Project there, and the names typed so far. */
export interface NewMachineSetup {
  readonly kernel: KernelId | null
  /** The Project's id on that machine. */
  readonly projectId: string | null
  readonly alias: string
  readonly agentName: string
  /** What the person chose for the agent (provider, account, model, variant, mode, permission): the Room on the new machine starts with it. */
  readonly picks: NewRoomPicks
}

export interface MachineRoomLaunchProps {
  readonly navigator: Navigator
  readonly creation: CreatingRooms
  readonly notify: (message: string) => void
  readonly onMoveDraftToCreating: (creatingId: string) => string
  readonly onRestoreCreatingDraft: (draftId: string) => void
  readonly onOpenNewRoom: (draft?: MachineRoomDraft, draftKey?: string) => void
  readonly onCloseNewRoom: () => void
  readonly onOpenSheetForVault: (draft: MachineRoomDraft) => void
  readonly onRoomCreated: (kernelId: KernelId, options: NewRoomOptions, agent: AgentRef & { readonly title: string; readonly projectId?: string | null; readonly options: NewRoomOptions }, draft: MachineRoomDraft, draftId: string, creatingId: string, loginsStaying: readonly string[]) => void
}

export interface MachineRoomLaunchState {
  readonly busy: boolean
  pendingMachineFor(key: string): PendingMachinePlan | null
  refusalFor(key: string): { readonly message: string } | null
  unfinishedMachineFor(key: string): string | null
  leaveUnfinishedFor(key: string, action: "delete" | "keep"): Promise<boolean>
  ambiguousSavedImagesFor(key: string): NonNullable<MachineSetupActions["ambiguousSavedImages"]>
  clearPendingMachine(key: string): void
  moveDraftState(from: string, to: string): void
  clearDraftState(key: string): void
  beginMachineRoom(key: string, plan: PendingMachinePlan, draft: MachineRoomDraft): void
  cancelMachineRoom(id: string): Promise<boolean>
  moveSheetMemory(from: string, to: string): void
}

export const MachineContributionsContext = createContext<MachineContributions | undefined>(undefined)

export interface MachineContributions {
  readonly renderProgress: (machine: CreatingMachineProgress, cancel?: () => void) => ReactNode
  readonly renderEstimate: (estimate: NonNullable<RoomBanner["estimate"]>) => ReactNode
  readonly Prompt: ComponentType<{
    readonly kernelId: KernelId | null
    readonly connection: string
    readonly onNote: (value: string | null) => void
    readonly wanted: boolean
    readonly active: boolean
    readonly refresh: number
    readonly onOffer: (available: boolean) => void
    readonly options: MachineRoomLaunchProps
    readonly onChange: (state: MachineRoomLaunchState) => void
    readonly sheet: (NewMachineSetup & { readonly draftKey: string }) | null
    readonly close: () => void
  }>
  readonly Inbox: ComponentType<{
    readonly kernels: readonly OutlineKernel[]
    readonly onChange: (content: ReactNode) => void
  }>
  readonly setupDescription: string
  readonly keepQuestion: string
}
