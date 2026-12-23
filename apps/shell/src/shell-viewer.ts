import { cloudRelayStatusRequest } from "@chariox/kernel-client/ipc-requests"
import { buildHostedCloudViewUrl, type ScopedSliceViewerTarget } from "@chariox/kernel-client/slice-screen-viewer"

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

export function createShellViewer(client: {
  send: (request: Record<string, unknown>) => Promise<Record<string, unknown>>
}) {
  return async (target: ScopedSliceViewerTarget): Promise<{ url: string; opened: boolean } | null> => {
    const response = await client.send(cloudRelayStatusRequest())
    const status = isPlainRecord(response) && Object.hasOwn(response, "CloudRelayStatus")
      ? response.CloudRelayStatus
      : undefined
    if (!isPlainRecord(status) || !Object.hasOwn(status, "profile")) {
      throw new Error("Expected CloudRelayStatus from kernel")
    }
    const profile = status.profile
    if (profile === null) return null
    if (!isPlainRecord(profile) || typeof profile.api_url !== "string" || profile.api_url.trim().length === 0) {
      throw new Error("Expected CloudRelayStatus profile with api_url from kernel")
    }
    const parsedApiUrl = new URL(profile.api_url)
    if ((parsedApiUrl.protocol !== "http:" && parsedApiUrl.protocol !== "https:") || parsedApiUrl.username !== "" || parsedApiUrl.password !== "") {
      throw new Error("Expected CloudRelayStatus api_url to use http or https without credentials")
    }
    // Scripts and remote shells return the link, never launch a browser on the execution host.
    return { url: buildHostedCloudViewUrl(profile.api_url, target), opened: false }
  }
}
