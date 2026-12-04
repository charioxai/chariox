import type { ProviderCatalog } from "./provider-catalog.js"
import { registerProviderCommandCatalogs, type ProviderCommandCatalog, type ProviderCommandCatalogs } from "./provider-command-catalog.js"

// The provider entries as the kernel sends them in its command catalogs.
function entry(
  provider: string,
  displayName: string,
  backends: Array<[string, string]>,
  hostsThirdPartyModels = false,
): ProviderCommandCatalog {
  return {
    provider,
    display_name: displayName,
    backends: backends.map(([id, label]) => ({ id, label })),
    hosts_third_party_models: hostsThirdPartyModels,
    source: "shipped",
    discovery: "none",
    commands: [],
  }
}

export function kernelProviderCommandCatalogs(): ProviderCommandCatalogs {
  return {
    antigravity: entry("antigravity", "Antigravity", [["antigravity", "Antigravity"]]),
    claude: entry("claude", "Claude", [["claude-p", "Claude -p"], ["claude-headless", "Claude headless"]]),
    codex: entry("codex", "Codex", [["codex", "Codex"]]),
    opencode: entry("opencode", "OpenCode", [["opencode", "OpenCode"]], true),
  }
}

// Makes the CLI's provider list the kernel's, as a connected CLI has it.
export function registerKernelProviders(): ProviderCommandCatalogs {
  return registerProviderCommandCatalogs(kernelProviderCommandCatalogs())
}

// What a connected CLI shows for tests that need providers and models to pick from.
export function testProviderCatalog(options: { source?: "local_fallback"; unavailableReason?: string } = {}): ProviderCatalog {
  const model = (variants: string[]) => ({
    id: "gpt-5.4",
    name: "gpt-5.4",
    status: "active",
    variants: Object.fromEntries(variants.map((variant) => [variant, {}])),
  })
  return {
    all: [
      { id: "codex", name: "Codex", remote_machine_aliases: [], models: { "gpt-5.4": model(["low", "medium", "high", "xhigh"]) } },
      { id: "opencode", name: "OpenCode", remote_machine_aliases: [], models: { "gpt-5.4": model(["low", "medium", "high"]) } },
    ],
    default: { codex: "gpt-5.4", opencode: "gpt-5.4" },
    connected: ["codex", "opencode"],
    ...(options.source ? { source: options.source } : {}),
    ...(options.unavailableReason ? { unavailable_reason: options.unavailableReason } : {}),
  }
}

// The kernel's command catalogs keyed by backend id, optionally marked as a local stand-in for tests of that marking.
export function testProviderCommandCatalogs(options: { catalogSource?: "local_fallback"; unavailableReason?: string } = {}): ProviderCommandCatalogs {
  const metadata = options.catalogSource
    ? { catalog_source: options.catalogSource, ...(options.unavailableReason ? { unavailable_reason: options.unavailableReason } : {}) }
    : {}
  return Object.fromEntries(
    Object.values(kernelProviderCommandCatalogs()).flatMap((catalog) =>
      catalog.backends.map((backend) => [backend.id, { ...catalog, provider: backend.id, ...metadata }] as const),
    ),
  )
}
