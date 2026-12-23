import type { RuntimeSession } from "./kernel-types.js"

export const SESSION_CONFIG_RESPONSE_LAYOUT_KEY = "ui.multiAgentResponseLayout"

export type SessionResponseLayout = "individual" | "split"

export function sessionResponseLayout(
  session: Pick<RuntimeSession, "config_state"> | null | undefined,
  fallback?: SessionResponseLayout | string | null,
): SessionResponseLayout {
  const values = session?.config_state?.values
  const configured = values && typeof values === "object"
    && Object.prototype.hasOwnProperty.call(values, SESSION_CONFIG_RESPONSE_LAYOUT_KEY)
    ? values[SESSION_CONFIG_RESPONSE_LAYOUT_KEY]
    : undefined
  return normalizeSessionResponseLayout(configured)
    ?? normalizeSessionResponseLayout(fallback)
    ?? "individual"
}

export function normalizeSessionResponseLayout(
  value?: string | null,
): SessionResponseLayout | null {
  if (typeof value !== "string") return null
  return value === "split" || value === "individual" ? value : null
}
