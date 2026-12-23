// MP-08 / MP-10 / MP-11: reconcile changed inventories below composer wiring.
import type { ComposerInventory } from "./cli-types.js"
import { registerProviderCommandCatalogs } from "./provider-command-catalog.js"
type Catalogs = Pick<ComposerInventory, "providerCatalog" | "providerCommandCatalogs" | "terminalCommandCatalog" | "catalogRevisions">
export async function reconcileComposerCatalogs(cached: Catalogs | undefined, reads: {
  revisions(): Promise<NonNullable<Catalogs["catalogRevisions"]> | null | undefined>
  provider(): Promise<Catalogs["providerCatalog"]>
  providerCommands(): Promise<Catalogs["providerCommandCatalogs"]>
  terminalCommands(): Promise<Catalogs["terminalCommandCatalog"]>
}): Promise<Catalogs> {
  const revisions = await reads.revisions()
  const unchanged = (key: "provider_catalog" | "provider_commands" | "terminal_commands") => {
    const nextRev = revisions && Object.prototype.hasOwnProperty.call(revisions, key) ? revisions[key] : undefined
    const cachedRevs = cached?.catalogRevisions
    const cachedRev = cachedRevs && Object.prototype.hasOwnProperty.call(cachedRevs, key) ? cachedRevs[key] : undefined
    return typeof nextRev === "string" && nextRev.length > 0 && cachedRev === nextRev
  }
  const [providerCatalog, providerCommandCatalogs, terminalCommandCatalog] = await Promise.all([
    unchanged("provider_catalog") && cached?.providerCatalog ? cached.providerCatalog : reads.provider(),
    unchanged("provider_commands") && cached?.providerCommandCatalogs ? cached.providerCommandCatalogs : reads.providerCommands(),
    unchanged("terminal_commands") && cached?.terminalCommandCatalog ? cached.terminalCommandCatalog : reads.terminalCommands(),
  ])
  return { providerCatalog, providerCommandCatalogs: registerProviderCommandCatalogs(providerCommandCatalogs), terminalCommandCatalog, ...(revisions ? { catalogRevisions: revisions } : {}) }
}
