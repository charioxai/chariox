import type { FastifyRequest } from "fastify"

const LOOPBACK_HOST = /^(127\.0\.0\.1|localhost|\[::1\])(?::(\d{1,5}))?$/i
const DUPLICATE_HEADER = Symbol("duplicate-header")

function isValidLoopbackHost(host: string): boolean {
  const match = LOOPBACK_HOST.exec(host)
  if (!match) return false
  const port = match[2]
  if (port === undefined) return true
  if (/^0\d/.test(port)) return false
  const numericPort = Number(port)
  return Number.isInteger(numericPort) && numericPort >= 1 && numericPort <= 65535
}

const singleHeader = (request: FastifyRequest, name: string): string | undefined | typeof DUPLICATE_HEADER => {
  const value = request.headers[name]
  if (Array.isArray(value)) {
    return value.length === 1 ? value[0] : DUPLICATE_HEADER
  }
  return value
}

export function invokesTrigger(request: FastifyRequest, base: string): boolean {
  const method = request.method.toUpperCase()
  if (method !== "GET" && method !== "HEAD" && method !== "OPTIONS") return true
  const path = request.url.split("?")[0]
  const query = request.query
  return method === "GET"
    && path === base
    && Boolean(query && typeof query === "object" && !Array.isArray(query) && Object.hasOwn(query as Record<string, unknown>, "prompt"))
}

/**
 * Why: binding to loopback does not authenticate the website making a request.
 * A foreign Host is DNS rebinding; a foreign Origin or cross-site fetch is
 * another page in the person's browser. Plain navigations from other pages
 * (the Chariox History link) may read the page but never invoke the trigger.
 * Returns the refusal reason, or null to let the request through.
 */
export function foreignRequestReason(request: FastifyRequest, base: string): string | null {
  const host = singleHeader(request, "host")
  if (typeof host !== "string" || !isValidLoopbackHost(host)) return "foreign host"
  const origin = singleHeader(request, "origin")
  if (origin === DUPLICATE_HEADER || (origin !== undefined && origin !== `http://${host}`)) return "foreign origin"
  const site = singleHeader(request, "sec-fetch-site")
  if (site === DUPLICATE_HEADER) return "cross-site fetch"
  if (site === undefined || site === "same-origin" || site === "none") return null
  if (invokesTrigger(request, base)) return "cross-site invocation"
  return singleHeader(request, "sec-fetch-mode") === "navigate" ? null : "cross-site fetch"
}
