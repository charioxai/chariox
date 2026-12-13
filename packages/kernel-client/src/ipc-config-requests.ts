import type { VaultUnlockDuration, VaultUnlockSurface } from "./vault-unlock-duration.js"
export * from "./vault-unlock-duration.js"
export function updateSessionConfigRequest(
  sessionId: string,
  attachmentId: string,
  values: Record<string, string>,
  requiresIdle = false,
) {
  return {
    UpdateSessionConfig: {
      session_id: sessionId,
      attachment_id: attachmentId,
      values,
      requires_idle: requiresIdle,
    },
  }
}

export function getUserConfigRequest() {
  return { GetUserConfig: null }
}

export function getUserConfigSchemaRequest() {
  return { GetUserConfigSchema: null }
}

export function setUserConfigValueRequest(path: string, value: string) {
  return {
    SetUserConfigValue: {
      path,
      value,
    },
  }
}

export function unsetUserConfigValueRequest(path: string) {
  return {
    UnsetUserConfigValue: {
      path,
    },
  }
}

export type CredentialVaultRequestContext = {
  readonly sessionId?: string | null
  readonly agentId?: string | null
}

export function setCredentialSecretRequest(key: string, value: string, context: CredentialVaultRequestContext = {}) {
  return {
    SetCredentialSecret: {
      ...(context.sessionId ? { session_id: context.sessionId } : {}),
      ...(context.agentId ? { agent_id: context.agentId } : {}),
      key,
      value,
    },
  }
}

export function deleteCredentialSecretRequest(key: string, context: CredentialVaultRequestContext = {}) {
  return {
    DeleteCredentialSecret: {
      ...(context.sessionId ? { session_id: context.sessionId } : {}),
      ...(context.agentId ? { agent_id: context.agentId } : {}),
      key,
    },
  }
}

export type CopyVaultEntryToKernelParams = {
  readonly credentialId: string
  readonly targetCredentialId?: string | null
  readonly targetKernelId: string
  readonly targetKeyThumbprint: string
  readonly replace?: boolean
}

export function copyVaultEntryToKernelRequest(params: CopyVaultEntryToKernelParams) {
  return {
    CopyVaultEntryToKernel: {
      credential_id: params.credentialId,
      ...(params.targetCredentialId ? { target_credential_id: params.targetCredentialId } : {}),
      target_kernel_id: params.targetKernelId,
      target_key_thumbprint: params.targetKeyThumbprint,
      replace: Boolean(params.replace),
    },
  }
}

export function getCredentialVaultStatusRequest() {
  return { GetCredentialVaultStatus: null }
}

export function lockCredentialVaultRequest() {
  return { LockCredentialVault: null }
}

/** The owner's own client chooses the first Vault passphrase; the kernel rejects replacing one. */
export function createCredentialVaultRequest(passphrase: string) {
  return { CreateCredentialVault: { origin: { kind: "passphrase", passphrase } } }
}

/** The owner's own client unlocks the kernel's existing Vault; no session, no agent. */
export function unlockCredentialVaultRequest(passphrase: string, duration: VaultUnlockDuration, surface: VaultUnlockSurface) {
  return { UnlockCredentialVault: { passphrase, duration, surface } }
}

/** Enables or disables machine-sealed unlock-at-kernel-start for the owner's Vault. */
export function setCredentialVaultUnlockAtStartRequest(enabled: boolean) {
  return { SetCredentialVaultUnlockAtStart: { enabled } }
}

export function manageCredentialVaultRequest(sessionId: string, agentId?: string | null) {
  return {
    ManageCredentialVault: {
      session_id: sessionId,
      ...(agentId ? { agent_id: agentId } : {}),
    },
  }
}
