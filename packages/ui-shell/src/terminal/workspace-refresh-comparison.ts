// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  WorkspaceFileContent,
  WorkspaceGitOverview,
  WorkspaceRepoFileListing,
} from "./workspace-state.js"

export function sameWorkspaceData(left: unknown, right: unknown): boolean {
  if (Object.is(left, right)) return true
  const leftJson = stableWorkspaceJson(left)
  const rightJson = stableWorkspaceJson(right)
  if (leftJson === null || rightJson === null) return false
  return leftJson === rightJson
}

export function workspaceOverviewComparable(overview: WorkspaceGitOverview | null): unknown {
  if (!overview) {
    return null
  }
  return {
    workspace_id: overview.workspace_id,
    worktree_id: overview.worktree_id,
    repo_root: overview.repo_root ?? null,
    repo_label: overview.repo_label ?? null,
    branch: overview.branch ?? null,
    compare_ref: overview.compare_ref,
    compare_refs: overview.compare_refs,
    totals: overview.totals,
    files: overview.files,
  }
}

export function workspaceRepoListingComparable(listing: WorkspaceRepoFileListing | undefined): unknown {
  if (!listing) {
    return null
  }
  return {
    workspace_id: listing.workspace_id,
    worktree_id: listing.worktree_id,
    path_prefix: listing.path_prefix,
    compare_ref: listing.compare_ref,
    total_entries: listing.total_entries,
    truncated: listing.truncated,
    entries: listing.entries,
  }
}

export function workspaceFileContentComparable(content: WorkspaceFileContent | null): unknown {
  if (!content) {
    return null
  }
  return {
    path: content.path,
    language: content.language,
    encoding: content.encoding,
    content_text: content.content_text,
    content_base64: content.content_base64,
    size_bytes: content.size_bytes,
    fingerprint: content.fingerprint,
    truncated: content.truncated,
    status: content.status,
    additions: content.additions,
    deletions: content.deletions,
    compare_ref: content.compare_ref,
  }
}

function canonicalizeWorkspaceValue(value: unknown, seen: WeakSet<object>): unknown {
  if (!value || typeof value !== "object") {
    return value
  }
  if (seen.has(value)) {
    throw new TypeError("Circular workspace value")
  }
  seen.add(value)
  try {
    if (Array.isArray(value)) {
      return value.map((item) => canonicalizeWorkspaceValue(item, seen))
    }
    const sorted: Record<string, unknown> = {}
    for (const key of Object.keys(value as Record<string, unknown>).sort()) {
      sorted[key] = canonicalizeWorkspaceValue((value as Record<string, unknown>)[key], seen)
    }
    return sorted
  } finally {
    seen.delete(value)
  }
}

function stableWorkspaceJson(value: unknown): string | null {
  try {
    return JSON.stringify(canonicalizeWorkspaceValue(value, new WeakSet())) ?? "undefined"
  } catch {
    return null
  }
}
