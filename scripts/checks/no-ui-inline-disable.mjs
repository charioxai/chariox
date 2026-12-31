// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Blocks newly added inline rule-disable comments in OSS UI packages and apps.
const UI_SCOPE = /^(?:packages\/(?:ui-shell|ui|ui-web-platform|terminal-os-model|terminal-domain|app-view-host|control-plane-none|transcript-view|tool-display|time)|apps\/(?:ui|desktop))\/.*\.(?:[cm]?[jt]sx?|css)$/
const DIRECTIVE = /(eslint-disable(?:-next-line|-line)?|@ts-ignore|@ts-expect-error|@ts-nocheck|biome-ignore|stylelint-disable(?:-next-line|-line)?|oxlint-disable)/

export default {
  name: 'no-ui-inline-disable',
  ratchet: 'diff',
  rule: 'UI exceptions to zero: never switch off a lint or type rule with an inline disable comment',
  rootFix: 'fix the underlying hook dependency, type signature, or lint violation instead of adding an inline suppression',
  scan(ctx) {
    const findings = []
    for (const [file, rows] of ctx.diff()) {
      if (!UI_SCOPE.test(file)) continue
      for (const row of rows) {
        if (row.sign !== '+') continue
        const m = DIRECTIVE.exec(row.text)
        if (!m) continue
        if (!/^\s*(?:\/\/|\/\*)/.test(row.text) && !/(?:\/\/|\/\*).*(?:eslint-disable|@ts-|biome-ignore|stylelint-disable|oxlint-disable)/.test(row.text)) continue
        findings.push({ file, line: row.line, what: `inline rule suppression (${m[1]}) added in UI code` })
      }
    }
    return findings
  },
}
