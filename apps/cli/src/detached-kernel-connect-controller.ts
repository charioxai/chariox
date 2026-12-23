import type { FooterFlash } from "./footer-flash-controller.js"
import type { ProviderCatalog } from "./provider-catalog.js"
import type { ProviderCommandCatalogs } from "./provider-command-catalog.js"

export type DetachedKernelLaunchDefaults = {
  provider?: string
  model?: string
  effort?: string
}

type DetachedKernelConnectControllerOptions = {
  logInfo?: (message: string, fields?: Record<string, unknown>) => void
  flashFooter: (message: string, tone: FooterFlash["tone"]) => void
  getProviderCatalog: () => Promise<ProviderCatalog>
  getProviderCommandCatalogs: () => Promise<ProviderCommandCatalogs>
  getConfiguredProviderLaunchDefaults?: () => Promise<DetachedKernelLaunchDefaults>
  applyLaunchDefaults?: (defaults: DetachedKernelLaunchDefaults) => void
  invalidateWaitingRoomInventory: () => void
  setProviderCatalog: (catalog: ProviderCatalog) => void
  setProviderCommandCatalogs: (catalogs: ProviderCommandCatalogs) => void
  setKernelConnected: (next: boolean) => void
  setDaemonDisconnected: (next: boolean) => void
  refreshWaitingRoomData: () => Promise<void>
}

export function createDetachedKernelConnectController(
  options: DetachedKernelConnectControllerOptions,
) {
  let connectGeneration = 0
  const connect = async (isActive: () => boolean = () => true) => {
    if (!isActive()) return
    const generation = ++connectGeneration
    const stillActive = () => generation === connectGeneration && isActive()
    options.logInfo?.("connecting detached cli to configured kernel endpoint")
    options.flashFooter("connecting to kernel...", "info")
    const [catalog, commandCatalogs, configuredDefaults] = await Promise.all([
      options.getProviderCatalog(),
      options.getProviderCommandCatalogs(),
      options.getConfiguredProviderLaunchDefaults
        ? options.getConfiguredProviderLaunchDefaults().catch(() => ({}))
        : Promise.resolve(undefined),
    ])
    if (!stillActive()) return
    options.invalidateWaitingRoomInventory()
    options.setProviderCatalog(catalog)
    options.setProviderCommandCatalogs(commandCatalogs)
    options.setKernelConnected(true)
    options.setDaemonDisconnected(false)
    if (configuredDefaults) {
      options.applyLaunchDefaults?.(configuredDefaults)
    }
    await options.refreshWaitingRoomData()
    if (stillActive()) options.flashFooter("connected to kernel", "info")
  }

  return { connect }
}
