// Shared by the hosted Settings panel and the phone's pre-login renderer.
// Keep this independent of browser, terminal and transport state.
export interface WifiNetwork {
  readonly ssid: string
  readonly strength: number
  readonly security: "password" | "enterprise" | "open"
  readonly connected: boolean
  readonly saved: boolean
}

export function wifiSelection(ssid: string) {
  return { action: "connect", ssid, selection_id: crypto.randomUUID() } as const
}

export function wifiRecovery(code: string | null) {
  switch (code) {
    case "wifi_password_ambiguous": return "choose"
    case "wifi_vault_locked": return "unlock"
    case "wifi_password_wrong": return "correct"
    case null: return "check"
    default: return "retry"
  }
}

export function wifiPanelRows(previous: readonly string[], networks: readonly WifiNetwork[], joining: string | null) {
  return mergeWifiNetworksInOrder(previous, networks).map(network => ({
    ...network,
    caption: network.ssid === joining ? "Joining…" : networkCaption(network),
    canJoin: !network.connected && network.security !== "enterprise",
  }))
}

function networkCaption(network: WifiNetwork): string {
  const parts: string[] = []
  if (network.connected) parts.push("Connected")
  else if (network.saved) parts.push("Saved")
  if (network.security === "enterprise") parts.push("Enterprise · Setup unavailable")
  else if (network.security === "password") parts.push("Password")
  else parts.push("Open")
  const strength = typeof network.strength === "number" && Number.isFinite(network.strength)
    ? Math.min(100, Math.max(0, Math.round(network.strength)))
    : 0
  parts.push(`${strength}%`)
  return parts.join(" · ")
}

/**
 * Keeps the visible Wi-Fi network list in a stable order while the panel is open (UI rule 4):
 * the connected network stays first, previously visible networks keep their positions across
 * signal fluctuations, and newly discovered networks are appended in kernel order.
 */
export function mergeWifiNetworksInOrder(
  previousSsids: readonly string[],
  incoming: readonly WifiNetwork[],
): readonly WifiNetwork[] {
  const safePrevious = Array.isArray(previousSsids) ? previousSsids : []
  const safeIncoming = Array.isArray(incoming)
    ? incoming.filter((network): network is WifiNetwork =>
      typeof network === "object" && network !== null && typeof network.ssid === "string")
    : []
  const bySsid = new Map<string, WifiNetwork>()
  for (const network of safeIncoming) {
    if (!bySsid.has(network.ssid)) bySsid.set(network.ssid, network)
  }
  const ordered: WifiNetwork[] = []
  const placed = new Set<string>()
  const push = (network: WifiNetwork) => {
    if (placed.has(network.ssid)) return
    placed.add(network.ssid)
    ordered.push(network)
  }
  for (const network of safeIncoming) {
    if (network.connected) push(network)
  }
  for (const ssid of safePrevious) {
    if (typeof ssid !== "string") continue
    const existing = bySsid.get(ssid)
    if (existing) push(existing)
  }
  for (const network of safeIncoming) push(network)
  return ordered
}
