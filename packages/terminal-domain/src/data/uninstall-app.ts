// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Domain action for uninstalling a non-system Chariox App via the existing UninstallApp kernel request.
import type { Navigator } from "../navigator/navigator.js"
import type { KernelId } from "../platform/kernel-link.js"

/** System Apps shipped by Chariox that cannot be uninstalled and show no Delete/Uninstall action. */
export const SYSTEM_APP_IDS: ReadonlySet<string> = new Set([
  "com.chariox.mail",
  "com.chariox.calendar",
  "com.chariox.contacts",
  "com.chariox.phone",
  "com.chariox.camera",
  "com.chariox.files",
  "com.chariox.music",
])

export const isSystemAppId = (appId: string): boolean => SYSTEM_APP_IDS.has(appId)

export interface UninstallAppInput {
  readonly kernelId: KernelId
  readonly installationId: string
  readonly appId: string
  readonly generation?: string
  readonly deleteData?: boolean
}

export type UninstallAppOutcome =
  | { readonly ok: true; readonly removedGeneration: string }
  | { readonly ok: false; readonly message: string }

function uninstallErrorText(code: string): string {
  switch (code) {
    case "conflict":
      return "This app changed on the machine. Close this dialog and try again."
    case "unauthorized":
      return "System apps cannot be deleted."
    case "not_found":
      return "This app is no longer installed on this machine."
    case "busy":
      return "This app is busy right now. Try again in a moment."
    default:
      return `Could not remove this app (${code}).`
  }
}

async function resolveGeneration(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  installationId: string,
  known?: string,
): Promise<string | null> {
  if (known && known.trim().length > 0) return known
  const listed = await navigator.requestKernel(kernelId, {
    ListAppInstallations: { session_id: null, after: null, limit: 100 },
  })
  const installations = (listed.AppInstallationsListed as { readonly installations?: readonly Record<string, unknown>[] } | undefined)?.installations
  const match = installations?.find(entry => entry.installation_id === installationId)
  return typeof match?.generation === "string" && match.generation.trim().length > 0 ? match.generation : null
}

/** Uninstalls an installed Chariox App through the existing `UninstallApp` kernel request. */
export async function uninstallInstalledApp(
  navigator: Pick<Navigator, "requestKernel">,
  input: UninstallAppInput,
): Promise<UninstallAppOutcome> {
  if (isSystemAppId(input.appId)) {
    return { ok: false, message: "System apps cannot be deleted." }
  }
  try {
    const generation = await resolveGeneration(navigator, input.kernelId, input.installationId, input.generation)
    if (!generation) {
      return { ok: false, message: "This app is no longer installed on this machine." }
    }
    const reply = await navigator.requestKernel(input.kernelId, {
      UninstallApp: {
        installation_id: input.installationId,
        expected_generation: generation,
        ...(input.deleteData ? { delete_data: true } : {}),
      },
    })
    const failed = reply.AppRequestFailed as { readonly code?: unknown } | undefined
    if (failed && typeof failed.code === "string") {
      return { ok: false, message: uninstallErrorText(failed.code) }
    }
    const genericError = reply.Error as { readonly message?: unknown } | undefined
    if (genericError && typeof genericError.message === "string" && genericError.message.trim().length > 0) {
      return { ok: false, message: genericError.message }
    }
    return { ok: true, removedGeneration: generation }
  } catch (caught) {
    return { ok: false, message: caught instanceof Error && caught.message ? caught.message : "Could not remove this app." }
  }
}
