// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The directories the kernel suggests for a typed workspace path, and whether that path is one, as New Room asks for them.
import { useEffect, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { reportBackgroundReadError } from "./ui-error.js"

export interface WorkspaceDirectoryStatus { readonly kernel: string; readonly path: string; readonly exists: boolean }

/** `scope` names the caller in the failure log; a failed read shows no suggestions and says nothing on screen. */
export function useWorkspaceDirectories(navigator: Navigator, kernel: string, path: string, active: boolean, scope: string) {
  const [directories, setDirectories] = useState<readonly string[]>([])
  const [status, setStatus] = useState<WorkspaceDirectoryStatus | null>(null)
  useEffect(() => {
    if (!active || !path.trim()) return
    let current = true
    const timer = setTimeout(() => {
      // A trailing slash asks the kernel to complete this directory itself, rather than its siblings.
      const exactPath = `${path.trim().replace(/\/+$/, "")}/`
      void Promise.all([navigator.prompts.workspaceSuggestions(kernel as KernelId, path), navigator.prompts.workspaceSuggestions(kernel as KernelId, exactPath)]).then(([paths, directory]) => {
        if (current) { setDirectories(paths); setStatus({ kernel, path, exists: directory.length > 0 }) }
      }, error => { if (current) { setDirectories([]); setStatus(null); reportBackgroundReadError(scope, error) } })
    }, 150)
    return () => { current = false; clearTimeout(timer) }
  }, [navigator, kernel, active, path, scope])
  return { directories, status, clear: () => setDirectories([]) }
}
