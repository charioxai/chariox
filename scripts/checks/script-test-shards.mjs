// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Completeness check: every tracked *.test.{mjs,js,cjs} file must be owned by an active CI job or script-tests shard.
import { assignScriptTestShards, verifyWorkflowCoverage } from '../ci/script-test-shards.mjs'

const WORKFLOW = '.github/workflows/ci.yml'

export default {
  name: 'script-test-shards',
  why: 'tracked script test file was not wired into CI',
  rule: 'CI completeness (row 2286): every tracked *.test.{mjs,js,cjs} file runs in CI',
  rootFix: 'wire the test into package.json or assign its path to a shard in scripts/ci/script-test-shards.mjs and .github/workflows/ci.yml',
  scan(ctx) {
    const ci = ctx.read(WORKFLOW)
    if (ci === null) return []
    const findings = []
    const { unowned } = assignScriptTestShards({ files: ctx.files, read: ctx.read })
    for (const file of unowned) {
      findings.push({ file, line: 0, what: 'tracked script test is not run by any CI job or shard' })
    }
    for (const problem of verifyWorkflowCoverage(ci)) {
      findings.push({ file: WORKFLOW, line: problem.line, what: problem.what })
    }
    return findings
  },
}
