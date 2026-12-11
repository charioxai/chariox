// Local 1037 (row 989): one row per provider CLI install a kernel launches from, with the
// newest official release. `ListComponentUpdates` and `SkipComponentUpdate` answer
// `ComponentUpdates`; `component_updates_changed` carries the same rows after a check or skip.

export type ComponentId = "claude" | "codex" | "opencode" | "antigravity"

export type ComponentInstallMethod = "npm" | "homebrew" | "standalone" | "unknown"

export type ComponentUpdateStatus = "current" | "available" | "manual"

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
  /** Only for `manual`, e.g. `brew upgrade opencode`. */
  manual_instruction: string | null
  last_checked_at_ms: number | null
  /** Keep the row with the highest revision when kernels report the same install. */
  revision: number
}
