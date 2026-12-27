// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Notice-origin gate (row 1600): only the shell renders <Toast> / imports toast primitives,
// and background hooks/subscriptions never raise "user-action" notices.
import ts from 'typescript'

const SCOPE = /^packages\/ui-shell\/src\/(?:terminal-os|screenshot)\/.*\.tsx?$/
const SKIP = /(?:\.test\.tsx?$|\/shell-test-support\.tsx$)/

export function noticeOriginFindings(file, text) {
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX)
  const findings = []
  const fail = (node, what) => {
    const line = source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1
    findings.push({ file, line, what })
  }
  const visit = (node, background = false) => {
    if (ts.isImportDeclaration(node) && /\/toast\.js$/.test(node.moduleSpecifier.text) && !file.endsWith('terminal-os/shell-toasts.tsx')) {
      fail(node, 'only terminal-os/shell-toasts.tsx may import the raw toast')
    }
    if (ts.isImportDeclaration(node) && /\/shell-toasts\.js$/.test(node.moduleSpecifier.text) && !file.endsWith('terminal-os/index.tsx')) {
      fail(node, 'only terminal-os/index.tsx may import shell-toasts')
    }
    if (ts.isImportDeclaration(node) && /\/capture-notice\.js$/.test(node.moduleSpecifier.text) && !file.endsWith('screenshot/overlay.ts')) {
      fail(node, 'only screenshot/overlay.ts may import capture-notice')
    }
    if (ts.isCallExpression(node)) {
      const name = node.expression.getText(source)
      const last = name.split('.').at(-1)
      if (['useEffect', 'useLayoutEffect', 'subscribe', 'onEvent', 'onStatus', 'setInterval'].includes(last)) {
        for (const argument of node.arguments) visit(argument, true)
        return
      }
      const argument = node.arguments[1]
      const actionOrigin = argument && (
        (ts.isStringLiteralLike(argument) && argument.text === 'user-action')
        || (ts.isObjectLiteralExpression(argument) && argument.properties.some(
          property => ts.isPropertyAssignment(property)
            && property.name.getText(source) === 'origin'
            && ts.isStringLiteral(property.initializer)
            && property.initializer.text === 'user-action',
        ))
      )
      if (background && ['notify', 'onProblem', 'setProblem', 'show'].includes(last) && actionOrigin) {
        fail(node, 'background work cannot raise a user-action notice')
      }
    }
    if ((ts.isJsxSelfClosingElement(node) || ts.isJsxOpeningElement(node)) && node.tagName.getText(source) === 'Toast' && !file.endsWith('terminal-os/shell-toasts.tsx')) {
      fail(node, 'only terminal-os/shell-toasts.tsx may render <Toast>')
    }
    ts.forEachChild(node, child => visit(child, background))
  }
  visit(source)
  return findings
}

export default {
  name: 'ui-notice-origins',
  why: 'enforced with zero baseline',
  rule: 'Action notices belong only to user actions (row 1600): only shell-toasts.tsx renders <Toast> and background effects/subscriptions never emit user-action notices',
  rootFix: 'route user-initiated action notices through the shell notice context and log background read errors via reportBackgroundReadError',
  scan(ctx) {
    const findings = []
    for (const file of ctx.files) {
      if (!SCOPE.test(file) || SKIP.test(file)) continue
      const text = ctx.read(file)
      if (text !== null) findings.push(...noticeOriginFindings(file, text))
    }
    return findings
  },
}
