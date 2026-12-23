// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export function hasActiveHomeProxyExtensionGrants(
  grants: readonly { readonly kind: string }[],
): boolean {
  return grants.some((grant) => grant.kind === "mcp" || grant.kind === "script" || grant.kind === "connector" || grant.kind === "app")
}

export function formatExtensionGrantPlacementSummary(
  grants: readonly { readonly kind: string }[],
  options: {
    readonly remote: boolean
    readonly countSeparator?: string
    readonly countLabel?: "grant" | "granted extension"
  },
): string {
  const countSeparator = options.countSeparator ?? " "
  const countLabel = options.countLabel ?? "grant"
  const counts = new Map<string, number>()
  for (const grant of grants) {
    counts.set(grant.kind, (counts.get(grant.kind) ?? 0) + 1)
  }
  const byKind = ["mcp", "script", "connector", "app"]
    .map((kind) => counts.get(kind) ? `${kind}${countSeparator}${counts.get(kind)}` : null)
    .filter(Boolean)
    .join(", ")
  const placement = options.remote
    ? (counts.get("mcp") || counts.get("script") || counts.get("connector") || counts.get("app"))
      ? "active tools home-proxy"
      : "home-proxy"
    : "worker-local"
  return `${grants.length} ${countLabel}${grants.length === 1 ? "" : "s"} (${placement}${byKind ? `; ${byKind}` : ""})`
}

export function formatExtensionGrantRuntimeDetail(
  grants: readonly { readonly kind: string }[],
  remote: boolean,
): string {
  if (!remote) {
    return "worker-local: definition and execution stay on the selected machine"
  }
  const activeHomeProxy = hasActiveHomeProxyExtensionGrants(grants)
  if (activeHomeProxy) {
    return "home-proxy: home owns definition, grants, credentials, and execution; worker receives projected tools"
  }
  return remote
    ? "home-proxy: home remains authoritative for projected remote extension tools"
    : "worker-local: definition and execution stay on the selected machine"
}

export function formatExtensionAuthorityBoundaryDetail(
  grants: readonly { readonly kind: string }[],
  remote: boolean,
): string {
  if (!remote) {
    return "definition and execution stay on the selected machine"
  }
  const activeHomeProxy = hasActiveHomeProxyExtensionGrants(grants)
  if (activeHomeProxy) {
    return "home validates every call; credentials never leave home"
  }
  return "home remains authoritative for projected remote extension tools"
}
