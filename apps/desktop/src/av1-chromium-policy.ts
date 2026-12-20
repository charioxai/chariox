// SPDX-License-Identifier: AGPL-3.0-only
// Frozen AV1 restricted Chromium launch arguments and profile preferences, matching
// OSS `packages/app-view-host/chromium-launch.mjs` byte-for-byte.
// Flags are an additional containment layer alongside opaque srcdoc sandboxing and CSP.

export const CLIENT_VIEW_CHROMIUM_ARGS: readonly string[] = Object.freeze([
  "--no-proxy-server",
  "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1, EXCLUDE [::1]",
  "--disable-background-networking",
  "--disable-component-update",
  "--disable-component-extensions-with-background-pages",
  "--disable-domain-reliability",
  "--disable-sync",
  "--disable-default-apps",
  "--disable-extensions",
  "--disable-breakpad",
  "--disable-client-side-phishing-detection",
  "--safebrowsing-disable-auto-update",
  "--no-pings",
  "--no-first-run",
  "--no-default-browser-check",
  "--disable-features=OptimizationHints,OptimizationGuideModelDownloading,OptimizationTargetPrediction,MediaRouter,AutofillServerCommunication,CertificateTransparencyComponentUpdater,InterestFeedContentSuggestions,Translate,Prerender2,SpeculationRulesPrefetch,PreloadingHeuristicsMLModel",
])

const safeResolverHostPattern = /^(?:\[[0-9a-fA-F:]+\]|[a-zA-Z0-9](?:[a-zA-Z0-9.-]{0,251}[a-zA-Z0-9])?)$/

/**
 * Chariox Desktop browser launch arguments & AV1 DNS boundary:
 * - Retains every AV1 hardening flag from OSS `CLIENT_VIEW_CHROMIUM_ARGS`.
 * - Chromium evaluates `--host-resolver-rules` once at process startup and cannot add a new
 *   `EXCLUDE <host>` dynamically when a person later pastes a pairing link to an arbitrary `wss://<relay>`.
 * - **Unseeded boundary (zero paired kernels):** No App View can mount before pairing, so unseeded
 *   launches omit the wildcard `MAP * ~NOTFOUND` rule to allow pairing any relay without restarting Chromium.
 *   Even if a view mounts in an unseeded profile, App View frames remain network- and prefetch-isolated via
 *   opaque `srcdoc` sandboxing, `HOST_CSP` (`default-src 'none'; connect-src 'none'`), `RTCPeerConnection`
 *   removal, `network_prediction_options: 2` (disabling DNS prefetch), and `dns_over_https: off`.
 * - **Configured/paired boundary (`allowedRelayHosts` in options or persisted `desktop-state.json`):**
 *   `buildDesktopShellChromiumArgs` restores strict `--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost,
 *   EXCLUDE 127.0.0.1, EXCLUDE [::1], EXCLUDE <relay-host>` so resolver-level DNS outside configured hosts
 *   is also suppressed by Chromium's host resolver.
 */
export const DESKTOP_SHELL_CHROMIUM_ARGS: readonly string[] = Object.freeze(
  CLIENT_VIEW_CHROMIUM_ARGS.filter(arg => !arg.startsWith("--host-resolver-rules=")),
)

export function buildDesktopShellChromiumArgs(options?: {
  /** Known relay/control-plane hostnames to EXCLUDE under `--host-resolver-rules=MAP * ~NOTFOUND`. */
  readonly allowedRelayHosts?: readonly string[]
}): readonly string[] {
  const hosts = options?.allowedRelayHosts
  if (!hosts || hosts.length === 0) return DESKTOP_SHELL_CHROMIUM_ARGS
  const uniqueExcludes = new Set<string>(["localhost", "127.0.0.1", "[::1]"])
  for (const rawHost of hosts) {
    const trimmed = rawHost.trim().toLowerCase()
    if (!trimmed || !safeResolverHostPattern.test(trimmed)) {
      throw new Error(`Invalid Desktop allowed relay hostname: ${rawHost}`)
    }
    uniqueExcludes.add(trimmed)
  }
  const resolverRule = `--host-resolver-rules=MAP * ~NOTFOUND, ${[...uniqueExcludes].map(h => `EXCLUDE ${h}`).join(", ")}`
  return [
    DESKTOP_SHELL_CHROMIUM_ARGS[0]!,
    resolverRule,
    ...DESKTOP_SHELL_CHROMIUM_ARGS.slice(1),
  ]
}

export const CLIENT_VIEW_CHROMIUM_PREFERENCES = Object.freeze({
  net: Object.freeze({ network_prediction_options: 2 }),
  safebrowsing: Object.freeze({ enabled: false, enhanced: false }),
  search: Object.freeze({ suggest_enabled: false }),
  dns_over_https: Object.freeze({ mode: "off" }),
})
