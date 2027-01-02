// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Existing kernel account contracts, shared by classic and OS renderers.
export const providerAccountsMinimumProtocolVersion = 267
export const providerLoginMethodMinimumProtocolVersion = 275
export const nativeProviderAccountImportMinimumProtocolVersion = 284

export function kernelSupportsProviderAccounts(protocolVersion: number | null | undefined): boolean {
  return typeof protocolVersion === "number"
    && protocolVersion >= providerAccountsMinimumProtocolVersion
}

export function kernelSupportsProviderLoginMethod(protocolVersion: number | null | undefined): boolean {
  return typeof protocolVersion === "number"
    && protocolVersion >= providerLoginMethodMinimumProtocolVersion
}

export function kernelSupportsNativeProviderAccountImport(protocolVersion: number | null | undefined): boolean {
  return typeof protocolVersion === "number"
    && protocolVersion >= nativeProviderAccountImportMinimumProtocolVersion
}

export function listProviderAccountProfilesRequest(provider?: string | null) {
  return { ListProviderAccountProfiles: { provider: provider ?? null } }
}

export function createProviderAccountProfileRequest(provider: string, label: string) {
  return { CreateProviderAccountProfile: { provider, label } }
}

export function linkProviderAccountProfileRequest(provider: string, label: string, path: string) {
  return { LinkProviderAccountProfile: { provider, label, path } }
}

export function importNativeProviderAccountProfileRequest(
  provider: string,
  protocolVersion: number | null | undefined,
) {
  if (!kernelSupportsNativeProviderAccountImport(protocolVersion)) {
    throw new Error(
      `native provider account import requires machine protocol ${nativeProviderAccountImportMinimumProtocolVersion} or newer`,
    )
  }
  return { ImportNativeProviderAccountProfile: { provider } }
}

export function renameProviderAccountProfileRequest(
  provider: string,
  accountProfile: string,
  label: string,
  everywhere?: boolean,
) {
  return {
    RenameProviderAccountProfile: {
      provider,
      account_profile: accountProfile,
      label,
      ...(everywhere !== undefined ? { everywhere } : {}),
    },
  }
}

export function setDefaultProviderAccountProfileRequest(provider: string, accountProfile: string) {
  return { SetDefaultProviderAccountProfile: { provider, account_profile: accountProfile } }
}

export function setProviderAccountClaudeModeRequest(
  provider: string,
  accountProfile: string,
  claudeMode: "standard" | "interactive",
  everywhere?: boolean,
) {
  return {
    SetProviderAccountClaudeMode: {
      provider,
      account_profile: accountProfile,
      claude_mode: claudeMode,
      ...(everywhere !== undefined ? { everywhere } : {}),
    },
  }
}

export function refreshProviderAccountProfileRequest(provider: string, accountProfile: string) {
  return { RefreshProviderAccountProfile: { provider, account_profile: accountProfile } }
}

export function removeProviderAccountProfileRequest(provider: string, accountProfile: string) {
  return { RemoveProviderAccountProfile: { provider, account_profile: accountProfile } }
}

export function deleteProviderAccountProfileDataRequest(provider: string, accountProfile: string) {
  return {
    DeleteProviderAccountProfileData: {
      provider,
      account_profile: accountProfile,
      confirmation_profile_id: accountProfile,
    },
  }
}

export function startProviderLoginRequest(
  provider: string,
  accountProfile: string,
  method?: string | null,
  protocolVersion?: number | null,
) {
  if (method && !kernelSupportsProviderLoginMethod(protocolVersion)) {
    throw new Error(
      `provider login method selection requires machine protocol ${providerLoginMethodMinimumProtocolVersion} or newer`,
    )
  }
  return {
    StartProviderLogin: {
      provider,
      account_profile: accountProfile,
      ...(method ? { method } : {}),
    },
  }
}

export function getProviderLoginStatusRequest(loginId: string) {
  return { GetProviderLoginStatus: { login_id: loginId } }
}

export function sendProviderLoginInputRequest(loginId: string, dataBase64: string) {
  return { SendProviderLoginInput: { login_id: loginId, data_base64: dataBase64 } }
}

export function sendProviderLoginVaultEntryRequest(loginId: string, credentialId: string) {
  return { SendProviderLoginVaultEntry: { login_id: loginId, credential_id: credentialId } }
}

export function cancelProviderLoginRequest(loginId: string) {
  return { CancelProviderLogin: { login_id: loginId } }
}

export function logoutProviderRequest(provider: string, accountProfile: string) {
  return { LogoutProvider: { provider, account_profile: accountProfile } }
}
