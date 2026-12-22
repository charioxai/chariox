import type { RelayCloudProfile } from "./preferences.js"

/** Private client/browser authority passed explicitly to control-plane adapters.
 * It is never a kernel status profile or a CLI preference. */
export type CloudControlProfile = RelayCloudProfile & {
  cloudSessionToken?: string
  authenticatedFetch?: (url: string | URL, options?: RequestInit) => Promise<Response>
}

function assertSafeControlPlaneUrl(url: string | URL): URL {
  let parsed: URL
  try {
    parsed = url instanceof URL ? url : new URL(url)
  } catch {
    throw new Error("insecure Cloud control-plane URL")
  }
  const isLoopbackHttp = parsed.protocol === "http:" && ["localhost", "127.0.0.1", "[::1]"].includes(parsed.hostname)
  if (parsed.username || parsed.password || (parsed.protocol !== "https:" && !isLoopbackHttp)) {
    throw new Error("insecure Cloud control-plane URL")
  }
  return parsed
}

/** MP-08 / MP-11: a long-running command resolves private authority per request.
 * The same serialized body is reused only after a rejected-access response. */
export async function cloudControlFetch(profile: CloudControlProfile, url: string | URL, options: RequestInit = {}): Promise<Response> {
  if (profile.authenticatedFetch) return profile.authenticatedFetch(url, options)
  const safeUrl = assertSafeControlPlaneUrl(url)
  const headers = new Headers(options.headers)
  for (const [name, value] of new Headers(cloudControlHeaders(profile))) headers.set(name, value)
  return fetch(safeUrl, {...options, headers, redirect: options.redirect === "manual" ? "manual" : "error"})
}

export function cloudControlHeaders(profile: CloudControlProfile): HeadersInit {
  const session = profile.cloudSessionToken?.trim()
  if (!session) throw new Error("Cloud control-plane actions require a client/browser login; kernel enrollment does not confer human account authority")
  return {accept: "application/json", "content-type": "application/json", authorization: `Bearer ${session}`}
}
