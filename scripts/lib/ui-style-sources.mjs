// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared UI source resolver for checks that run identically in OSS (packages/ui-shell, apps/ui)
// and in Cloud (apps/web + pinned oss-ui/).
import { existsSync, readdirSync } from 'node:fs'
import { join, relative } from 'node:path'

const OSS_SHELL = 'packages/ui-shell/'
const OSS_SHELL_SRC = OSS_SHELL + 'src/'
const OSS_UI_SRC = 'apps/ui/src/'
const CLOUD_OSS_SHELL = 'oss-ui/packages/ui-shell/'
const CLOUD_OSS_SHELL_SRC = CLOUD_OSS_SHELL + 'src/'
const CLOUD_WEB_SRC = 'apps/web/src/'

export function isCloudRepo(ctx) {
  return ctx.files.some(f => f.startsWith('oss-ui/') || f.startsWith('apps/web/'))
    || Boolean(ctx.root && existsSync(join(ctx.root, CLOUD_OSS_SHELL + 'package.json')))
}

export function ossPrefix(ctx) {
  return isCloudRepo(ctx) ? 'oss-ui/' : ''
}

// Cloud copies of code that moved into oss-ui stay excluded from apps/web/tsconfig.json
// (and negated in pnpm-workspace.yaml) until deleted; they are not built and ship in no bundle.
export function excludedWebSources(ctx) {
  const raw = ctx.read('apps/web/tsconfig.json')
  if (raw === null) return new Set()
  const config = JSON.parse(raw)
  return new Set((config.exclude ?? []).map(p => 'apps/web/' + p))
}

export function excludedWorkspacePrefixes(ctx) {
  const raw = ctx.read('pnpm-workspace.yaml')
  if (raw === null) return []
  const prefixes = []
  for (const line of raw.split('\n')) {
    const match = /^\s*-\s*['"]?!([^'"#\s]+)['"]?/.exec(line)
    if (match) prefixes.push(match[1].replace(/\/+$/, '') + '/')
  }
  return prefixes
}

export function* installedSources(ctx, directory) {
  if (!ctx.root) return
  const srcDir = join(ctx.root, directory, 'src')
  if (!existsSync(srcDir)) return
  const installed = readdirSync(srcDir, { recursive: true, withFileTypes: true })
  for (const entry of installed) {
    if (entry.isFile()) yield relative(ctx.root, join(entry.parentPath, entry.name)).replace(/\\/g, '/')
  }
}

// Yields { file, path, text } across the active UI sources:
// - In OSS: packages/ui-shell/src/** and apps/ui/src/**
// - In Cloud: non-excluded apps/web/src/** plus installed oss-ui/packages/ui-shell/src/**
export function* uiStyleSources(ctx, scope, skip) {
  if (isCloudRepo(ctx)) {
    const excluded = excludedWebSources(ctx)
    const files = new Set(ctx.files.filter(f => (f.startsWith(CLOUD_WEB_SRC) && !excluded.has(f)) || f.startsWith(CLOUD_OSS_SHELL_SRC)))
    for (const file of installedSources(ctx, CLOUD_OSS_SHELL)) files.add(file)
    for (const sourcePath of [...files].sort()) {
      const file = sourcePath.startsWith(CLOUD_OSS_SHELL_SRC) ? CLOUD_WEB_SRC + sourcePath.slice(CLOUD_OSS_SHELL_SRC.length) : sourcePath
      if (!scope.test(file) || skip.test(file)) continue
      const text = ctx.read(sourcePath)
      if (text === null) throw new Error('Missing style source ' + sourcePath + '. Run pnpm install.')
      yield { file, path: sourcePath, text }
    }
    return
  }

  for (const file of ctx.files) {
    if (!file.startsWith(OSS_SHELL_SRC) && !file.startsWith(OSS_UI_SRC)) continue
    if (!scope.test(file) || skip.test(file)) continue
    const text = ctx.read(file)
    if (text === null) continue
    yield { file, path: file, text }
  }
}
