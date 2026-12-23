// The Browser page view exists twice: packages/ui-shell/src/kernel is the one every page uses, packages/kernel-client/src holds
// a second copy that only tests and drills use. Six guards once went into the second copy alone, so no page had them.
// Until that copy is deleted it may only shrink. Its types are shared with the kernel's request types and stay editable.
// Diff-aware: a line added to the copy since the merge base is red. Delete this check together with the copy.
const COPY = /^packages\/kernel-client\/src\/browser-mirror(?!-types\.ts$)[\w-]*\.ts$/

export default {
  name: 'one-page-view',
  ratchet: 'diff',
  rule: 'AGENTS.md "Writing clean code": one place for each behaviour; the page view is packages/ui-shell/src/kernel',
  rootFix: 'make the change in the file of the same name in packages/ui-shell/src/kernel and leave the copy in packages/kernel-client as it is, or delete the copy',
  scan(ctx) {
    const findings = []
    for (const [file, rows] of ctx.diff()) {
      const added = COPY.test(file) && !file.endsWith('.test.ts') && rows.find(row => row.sign === '+')
      if (added) findings.push({ file, line: added.line, what: 'a change to the second copy of the page view, which no page uses' })
    }
    return findings
  },
}
