// Local 1040 (row 989): one row per provider CLI install a kernel launches from and one for the
// kernel itself (`chariox`), with the newest official release. `ListComponentUpdates`,
// `SkipComponentUpdate` and `ApplyComponentUpdate` answer `ComponentUpdates`;
// `component_updates_changed` carries the same rows after a check, skip or update.

/** The kernel reports its own ID or a provider ID from its registry. */
export type ComponentId = string

export type ComponentInstallMethod = "npm" | "homebrew" | "standalone" | "unknown"

/** `available` offers Update; `manual` offers none; `failed` offers Update again. */
export type ComponentUpdateStatus = "current" | "available" | "manual" | "applying" | "failed"

export type ComponentUpdateEntry = {
  /** Stable per machine and install; rows of several kernels merge on machine_id + install_id. */
  install_id: string
  machine_id: string
  component_id: ComponentId
  serving_kernel_ids: string[]
  installed_version: string | null
  /** Null when current, including a release the person skipped. */
  available_version: string | null
  install_method: ComponentInstallMethod
  status: ComponentUpdateStatus
  /** Only for `manual`, e.g. `brew upgrade opencode`; null when no command is known. */
  manual_instruction: string | null
  /** Only for `failed`: a short sentence for the person, never an installer log or a path. */
  failure: string | null
  last_checked_at_ms: number | null
  /** Keep the row with the highest revision when kernels report the same install. */
  revision: number
}
