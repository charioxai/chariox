// SPDX-FileCopyrightText: Chariox contributors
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
 * - Default Desktop launches retain EVERY AV1 hardening flag from OSS `CLIENT_VIEW_CHROMIUM_ARGS`,
 *   including `--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1, EXCLUDE [::1]`,
 *   so the browser resolver stays strictly loopback-only whenever untrusted-App AV1 containment is attested.
 * - When explicit non-loopback `allowedRelayHosts` are provided, `buildDesktopShellChromiumArgs` keeps
 *   `MAP * ~NOTFOUND` active while adding explicit `EXCLUDE <host>` entries, and `startDesktopHost`
 *   downgrades host attestation from `"av1-restricted-chromium"` to `"desktop-shell"` so untrusted Apps
 *   are never admitted inside a browser whose resolver permits non-loopback hosts.
 */
export const DESKTOP_SHELL_CHROMIUM_ARGS: readonly string[] = CLIENT_VIEW_CHROMIUM_ARGS

export function buildDesktopShellChromiumArgs(options?: {
  /** Known relay/control-plane hostnames to EXCLUDE under `--host-resolver-rules=MAP * ~NOTFOUND`. */
  readonly allowedRelayHosts?: readonly string[]
}): readonly string[] {
  const hosts = options?.allowedRelayHosts
  if (!hosts || hosts.length === 0) return CLIENT_VIEW_CHROMIUM_ARGS
  const uniqueExcludes = new Set<string>(["localhost", "127.0.0.1", "[::1]"])
  for (const rawHost of hosts) {
    const trimmed = rawHost.trim().toLowerCase()
    if (!trimmed || !safeResolverHostPattern.test(trimmed)) {
      throw new Error(`Invalid Desktop allowed relay hostname: ${rawHost}`)
    }
    uniqueExcludes.add(trimmed)
  }
  const resolverRule = `--host-resolver-rules=MAP * ~NOTFOUND, ${[...uniqueExcludes].map(h => `EXCLUDE ${h}`).join(", ")}`
  return CLIENT_VIEW_CHROMIUM_ARGS.map(arg => (arg.startsWith("--host-resolver-rules=") ? resolverRule : arg))
}

export const CLIENT_VIEW_CHROMIUM_PREFERENCES = Object.freeze({
  net: Object.freeze({ network_prediction_options: 2 }),
  safebrowsing: Object.freeze({ enabled: false, enhanced: false }),
  search: Object.freeze({ suggest_enabled: false }),
  dns_over_https: Object.freeze({ mode: "off" }),
})
