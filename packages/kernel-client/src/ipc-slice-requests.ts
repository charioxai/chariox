import type { SliceDisplayBackend } from "./kernel-types-cloud.js"
import type { ContextDevelopmentSetup } from "./context-transfer-types.js"

export function listSlicesRequest() {
  return { ListSlices: null }
}

export const DEFAULT_HEADED_SLICE_DISPLAY_BACKEND = "selkies" as const

export function createSliceRequest(options: {
  name: string
  backend?: "local_docker" | "ssh_docker"
  os?: string
  displayMode?: "headless" | "headed"
  displayBackend?: SliceDisplayBackend
  workspaceId?: string | null
  worktreeId?: string | null
  workspaceMount?: string | null
  sourceSliceRef?: string | null
  developmentSetup?: ContextDevelopmentSetup | null
  workerKernelRef?: string | null
  displayUrl?: string | null
  providerAuth?: unknown[]
  fromSavedState?: string | null
  base?: "default" | "clean" | null
}) {
  return {
    CreateSlice: {
      name: options.name,
      backend: options.backend ?? "local_docker",
      os: options.os ?? "linux",
      display_mode: options.displayMode ?? "headless",
      ...(options.displayMode === "headed"
        ? { display_backend: options.displayBackend ?? DEFAULT_HEADED_SLICE_DISPLAY_BACKEND }
        : options.displayBackend === undefined
          ? {}
          : { display_backend: options.displayBackend }),
      workspace_id: options.workspaceId ?? null,
      worktree_id: options.worktreeId ?? null,
      workspace_mount: options.workspaceMount ?? null,
      ...(options.sourceSliceRef ? {source_slice_ref: options.sourceSliceRef} : {}),
      ...(options.developmentSetup
        ? { development: serializeSliceDevelopment(options.developmentSetup) }
        : {}),
      worker_kernel_ref: options.workerKernelRef ?? null,
      display_url: options.displayUrl ?? null,
      provider_auth: options.providerAuth ?? [],
      from_saved_state: options.fromSavedState ?? null,
      base: options.base ?? null,
    },
  }
}

/** A slice works on exactly one Project, which the kernel reads as a selection of one. */
function serializeSliceDevelopment(
  development: ContextDevelopmentSetup,
) {
  if (development.kind === "empty") return { kind: "empty" } as const
  const [project, ...others] = development.projects
  if (!project || others.length > 0) throw new Error("A slice works on exactly one Project.")
  return {
    kind: "source_projects" as const,
    projects: [{
      project_id: project.projectId,
      repositories: project.repositories.map((repository) => ({
        role: repository.role,
        workspaceId: repository.workspaceId,
        worktreeId: repository.worktreeId,
      })),
    }],
  }
}

export function getSliceRequest(sliceRef: string) {
  return { GetSlice: { slice_ref: sliceRef } }
}

export function startSliceRequest(sliceRef: string, interactive = false) {
  return { StartSlice: { slice_ref: sliceRef, ...(interactive ? { interactive: true } : {}) } }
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

export function importSliceProviderAuthRequest(sliceRef: string, provider: string, accountProfile: string) {
  return {
    ImportSliceProviderAuth: {
      slice_ref: sliceRef,
      provider,
      account_profile: accountProfile,
    },
  }
}

export function removeSliceProviderAuthRequest(sliceRef: string, provider: string, accountProfile: string) {
  return {
    RemoveSliceProviderAuth: {
      slice_ref: sliceRef,
      provider,
      account_profile: accountProfile,
    },
  }
}

export function startSliceProviderLoginRequest(sliceRef: string, provider: string, accountProfile: string) {
  return {
    StartSliceProviderLogin: {
      slice_ref: sliceRef,
      provider,
      account_profile: accountProfile,
    },
  }
}

export function getSliceDisplayEndpointRequest(
  sliceRef: string,
  room?: {
    sessionId: string
    attachmentId: string
    viewerPublicKey: string
    sharedDisplay?: import("./kernel-types-cloud.js").RoomDisplayOffer
  },
) {
  return {
    GetSliceDisplayEndpoint: {
      slice_ref: sliceRef,
      ...(room === undefined
        ? {}
        : {
            session_id: room.sessionId,
            attachment_id: room.attachmentId,
            viewer_public_key: room.viewerPublicKey,
            ...(room.sharedDisplay ? {shared_display:room.sharedDisplay} : {}),
          }),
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

export type SliceStateSaveMode = "restart_agents" | "shutdown"
export type SliceStateSaveScope = "this_slice" | "future_slices"

export function saveSliceStateRequest(
  sliceRef: string,
  mode?: SliceStateSaveMode | null,
  scope?: SliceStateSaveScope | null,
) {
  return { SaveSliceState: { slice_ref: sliceRef, ...(mode == null ? {} : { mode }), ...(scope == null ? {} : { scope }) } }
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
      name: name ?? null,
    },
  }
}

export function restoreSliceBackupRequest(sliceRef: string, backupRef: string) {
  return {
    RestoreSliceBackup: {
      slice_ref: sliceRef,
      backup_ref: backupRef,
    },
  }
}
