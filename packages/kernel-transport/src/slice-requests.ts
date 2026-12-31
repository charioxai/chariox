// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type SliceProviderAuthSummary = {
  readonly provider: string
  readonly state: "unknown" | "not_configured" | "configured" | "authenticated"
  readonly auth_type?: string | null
  readonly account_id?: string | null
  readonly email?: string | null
  readonly organization_id?: string | null
  readonly organization_name?: string | null
  readonly subscription_type?: string | null
  readonly alias?: string | null
  readonly source: string
}

export type SliceDevelopmentSelection =
  | { readonly kind: "empty" }
  | {
    readonly kind: "source_projects"
    readonly projects: readonly {
      readonly projectId: string
      readonly repositories: readonly {
        readonly role: "primary" | "supporting"
        readonly workspaceId: string
        readonly worktreeId: string | null
      }[]
    }[]
  }

export type SliceRecord = {
  readonly source_slice_ref?: string | null
  readonly id: string
  readonly name: string
  readonly session_id?: string | null
  readonly session_ids?: readonly string[]
  readonly agent_ids?: readonly string[]
  readonly backend: "local_docker" | "ssh_docker"
  readonly os: string
  readonly display_mode?: "headless" | "headed"
  readonly status: "stopped" | "starting" | "stopping" | "running" | "unhealthy"
  readonly last_operation?: string | null
  readonly last_operation_status?: "accepted" | "in_progress" | "completed" | "failed" | "reconciled" | null
  readonly last_error?: string | null
  readonly last_operation_at_ms?: number | null
  readonly workspace_id?: string | null
  readonly worktree_id?: string | null
  readonly workspace_mount?: string | null
  readonly development?: SliceDevelopmentSelection | null
  readonly worker_kernel_ref: string
  readonly worker_kernel_id?: string | null
  readonly worker_machine_id?: string | null
  readonly local_docker_ports?: SliceLocalDockerPorts | null
  readonly providers?: readonly string[]
  readonly provider_auth?: readonly SliceProviderAuthSummary[]
  readonly saved_state_ref?: string | null
  readonly saved_state_status?: "saved" | "missing" | "failed" | null
  readonly saved_state_updated_at_ms?: number | null
  readonly display_endpoint?: { readonly url?: string | null } | null
}

export type SliceSavedStateRecord = {
  readonly id: string
  readonly slice_name: string
  readonly source_slice_id: string
  readonly backend: "local_docker" | "ssh_docker"
  readonly os: string
  readonly image_ref: string
  readonly home_archive_path: string
  readonly manifest_path?: string | null
  readonly created_at_ms: number
  readonly updated_at_ms: number
  readonly size_bytes?: number | null
}

export type SliceBackupRecord = {
  readonly id: string
  readonly name: string
  readonly source_slice_id: string
  readonly source_state_id: string
  readonly image_ref: string
  readonly home_archive_path: string
  readonly manifest_path?: string | null
  readonly created_at_ms: number
  readonly size_bytes?: number | null
}

export type SliceLocalDockerPorts = {
  readonly codex: number
  readonly opencode: number
  readonly kernel: number
  readonly mcp: number
  readonly relay: number
  readonly novnc: number
  readonly codex_range_start: number
  readonly opencode_range_start: number
}

export type SliceStateSaveMode = "restart_agents" | "shutdown"
export type SliceStateSaveScope = "this_slice" | "future_slices"

export type SliceLogEntry = {
  readonly source: string
  readonly path?: string | null
  readonly text: string
  readonly truncated?: boolean
}

export const selkiesDisplayAdmissionMinimumProtocolVersion = 293

export function kernelSupportsSelkiesDisplayAdmission(
  protocolVersion: number | null | undefined,
): boolean {
  return typeof protocolVersion === "number"
    && protocolVersion >= selkiesDisplayAdmissionMinimumProtocolVersion
}

export function listSlicesRequest() {
  return { ListSlices: null }
}

export function getSliceRequest(sliceRef: string) {
  return { GetSlice: { slice_ref: sliceRef } }
}

export function createSliceRequest(options: {
  readonly name: string
  readonly workspaceId?: string | null
  readonly worktreeId?: string | null
  readonly sourceSliceRef?: string | null
  readonly workspaceMount?: string | null
  readonly development?: SliceDevelopmentSelection | null
  readonly displayMode?: "headless" | "headed"
  readonly displayBackend?: "novnc" | "selkies" | null
  readonly workerKernelRef?: string | null
  readonly fromSavedState?: string | null
  readonly base?: "default" | "clean" | null
}) {
  return {
    CreateSlice: {
      name: options.name,
      backend: "local_docker",
      os: "linux",
      display_mode: options.displayMode ?? "headless",
      ...(options.displayBackend ? { display_backend: options.displayBackend } : {}),
      workspace_id: options.workspaceId ?? null,
      worktree_id: options.worktreeId ?? null,
      workspace_mount: options.workspaceMount ?? null,
      ...(options.sourceSliceRef ? {source_slice_ref: options.sourceSliceRef} : {}),
      ...(options.development ? { development: options.development } : {}),
      worker_kernel_ref: options.workerKernelRef?.trim() || null,
      display_url: null,
      provider_auth: [],
      from_saved_state: options.fromSavedState?.trim() || null,
      base: options.base ?? null,
    },
  }
}

export const interactiveSliceStartMinimumProtocolVersion = 371

export function assertInteractiveSliceStartSupported(protocolVersion: number | null | undefined): void {
  if (!Number.isInteger(protocolVersion) || (protocolVersion ?? 0) < interactiveSliceStartMinimumProtocolVersion) {
    throw new Error(`Upgrade the selected machine to protocol ${interactiveSliceStartMinimumProtocolVersion} or newer before starting a slice with machine-owned export review.`)
  }
}

export function startSliceRequest(sliceRef: string, interactive = false, protocolVersion?: number | null) {
  if (interactive) assertInteractiveSliceStartSupported(protocolVersion)
  return { StartSlice: { slice_ref: sliceRef, ...(interactive ? {interactive: true} : {}) } }
}

export function stopSliceRequest(sliceRef: string) {
  return { StopSlice: { slice_ref: sliceRef } }
}

export function deleteSliceRequest(sliceRef: string) {
  return { DeleteSlice: { slice_ref: sliceRef } }
}

export function repairMachineSlicesRequest(options?: {
  readonly credentialId?: string
  readonly timeoutSeconds?: number
}) {
  return {
    RepairMachineSlices: {
      ...(options?.credentialId ? { credential_id: options.credentialId } : {}),
      ...(options?.timeoutSeconds !== undefined ? { timeout_seconds: options.timeoutSeconds } : {}),
    },
  }
}

export function importSliceProviderAuthRequest(sliceRef: string, provider: string) {
  return {
    ImportSliceProviderAuth: {
      slice_ref: sliceRef,
      provider,
    },
  }
}

export function removeSliceProviderAuthRequest(sliceRef: string, provider: string) {
  return {
    RemoveSliceProviderAuth: {
      slice_ref: sliceRef,
      provider,
    },
  }
}

export function startSliceProviderLoginRequest(sliceRef: string, provider: string) {
  return {
    StartSliceProviderLogin: {
      slice_ref: sliceRef,
      provider,
    },
  }
}

export function setSliceProviderAuthAliasRequest(sliceRef: string, provider: string, alias: string | null) {
  return {
    SetSliceProviderAuthAlias: {
      slice_ref: sliceRef,
      provider,
      alias,
    },
  }
}

export function getSliceDisplayEndpointRequest(
  sliceRef: string,
  admission?: {
    readonly sessionId: string
    readonly attachmentId: string
    readonly viewerPublicKey: string
    readonly sharedDisplay?: {codecs:readonly string[];bitrate:number;device_scale_factor:1|2;resume_hint?:string}
  },
) {
  return {
    GetSliceDisplayEndpoint: {
      slice_ref: sliceRef,
      ...(admission ? {
        session_id: admission.sessionId,
        attachment_id: admission.attachmentId,
        viewer_public_key: admission.viewerPublicKey,
        ...(admission.sharedDisplay ? {shared_display:admission.sharedDisplay} : {}),
      } : {}),
    },
  }
}

export function getSliceLogsRequest(sliceRef: string, tailLines?: number | null) {
  return {
    GetSliceLogs: {
      slice_ref: sliceRef,
      tail_lines: tailLines ?? null,
    },
  }
}

export function listSliceAuditRequest(sliceRef: string, limit?: number | null) {
  return {
    ListSliceAudit: {
      slice_ref: sliceRef,
      ...(limit == null ? {} : { limit }),
    },
  }
}

export function saveSliceStateRequest(
  sliceRef: string,
  mode?: SliceStateSaveMode | null,
  scope?: SliceStateSaveScope | null,
) {
  return {
    SaveSliceState: {
      slice_ref: sliceRef,
      ...(mode == null ? {} : { mode }),
      ...(scope == null ? {} : { scope }),
    },
  }
}

export function getSliceStateStatusRequest(sliceRef: string) {
  return { GetSliceStateStatus: { slice_ref: sliceRef } }
}

export function resetSliceStateRequest(sliceRef: string) {
  return { ResetSliceState: { slice_ref: sliceRef } }
}

export function createSliceBackupRequest(sliceRef: string, name?: string | null) {
  return {
    CreateSliceBackup: {
      slice_ref: sliceRef,
      name: name?.trim() || null,
    },
  }
}
