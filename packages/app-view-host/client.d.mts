// SPDX-License-Identifier: AGPL-3.0-only
export interface AppViewTheme {
  readonly base: "light" | "dark"
  readonly look?: string
  readonly tokens?: Readonly<Record<string, string>>
}

export interface AppViewBridgeCallOptions {
  readonly handoff_replay?: boolean
  readonly operation_id?: string
  readonly expected_state_revision?: string
  readonly draft_ref?: {
    readonly ref_id: string
    readonly total_bytes: number
    readonly sha256: string
    readonly entity_id: string
    readonly base_revision: string
  }
}

export interface AppViewConfirmLeaveDetails {
  readonly reason: string
  readonly dirty: boolean
  readonly timedOut: boolean
}

export type AppViewConfirmLeave = (details: AppViewConfirmLeaveDetails) => boolean | Promise<boolean>

export interface AppViewCloseOptions {
  readonly timeoutMs?: number
  readonly force?: boolean
  readonly confirmLeave?: AppViewConfirmLeave | null
}

export interface MountedAppView {
  /** Settles when the verified view is mounted in the trusted host; rejects when it cannot be. */
  readonly ready: Promise<void>
  send(event: Record<string, unknown>): Promise<void>
  sendFooterAction(event: { readonly id: string; readonly pressed?: boolean }): Promise<void>
  sendDictation(payload: { readonly phase: "idle" | "listening" | "transcribing"; readonly partialText?: string; readonly words?: string; readonly error?: string | null }): Promise<void>
  navigate(event: { readonly route: string; readonly params?: Readonly<Record<string, string>> }): Promise<void>
  setVisible(visible: boolean): Promise<void>
  sendExternalFiles(payload: { readonly grantIds: readonly string[]; readonly files: readonly { readonly name: string; readonly bytes: number }[] }): Promise<void>
  setTheme(theme: AppViewTheme): Promise<void>
  requestBeforeUpdate(event: { readonly handoffId: string; readonly generation: string; readonly nextGeneration?: string | null; readonly deadlineMs?: number }): Promise<void>
  restoreHandoff(event: { readonly handoffId: string; readonly entityId: string; readonly baseRevision: string; readonly draft?: string | null; readonly draftRef?: unknown; readonly sha256?: string; readonly draftLocalStep?: number; readonly settledSteps?: readonly unknown[]; readonly terminalOutcome?: unknown }): Promise<void>
  sendHandoffInput(event: { readonly handoffId: string; readonly seq: number; readonly payload: unknown }): Promise<void>
  abortHandoff(handoffId: string): Promise<void>
  hasUnsavedChanges(): boolean
  close(options?: AppViewCloseOptions): Promise<void>
}
export interface PreloadedAppHost {
  dispose(): void
}
export interface DormantAppView {
  /** Resolves when the verified host shell and empty srcdoc document are loaded (zero App JS executed). */
  readonly ready: Promise<void>
  isUsable(): boolean
  dispose(): void
}
export function preloadAppHost(container: Element, hostUrl: string): PreloadedAppHost
export function prepareDormantAppView(container: Element, options: { readonly hostUrl: string; readonly bundle: unknown; readonly trust: unknown; readonly allowedOrigins?: readonly string[]; readonly theme?: AppViewTheme; readonly timeoutMs?: number }): DormantAppView
export function mountAppView(container: Element, options: { readonly hostUrl: string; readonly bundle: unknown; readonly trust: unknown; readonly allowedOrigins?: readonly string[]; readonly theme?: AppViewTheme; readonly call: (method: string, input: unknown, options?: AppViewBridgeCallOptions) => Promise<unknown>; readonly timeoutMs?: number; readonly confirmLeave?: AppViewConfirmLeave | null; readonly onContentReady?: (() => void) | null; readonly preloadedHost?: PreloadedAppHost | null; readonly dormant?: DormantAppView | null }): MountedAppView
