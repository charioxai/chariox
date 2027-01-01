#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Idempotent TypeScript AST codemod for no-dom-node-assert (rows 622 / 2626).
// Rewrites unsafe DOM-node equality assertions (assert.equal/strictEqual/notEqual/notStrictEqual
// and provably-equivalent flat array assert.deepEqual) into safe boolean/length assertions so
// failures never dump the JSDOM graph via util.inspect. Names every site it cannot convert safely.
import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import ts from 'typescript'
import { findDomNodeAssertCalls } from '../checks/no-dom-node-assert.mjs'

const EQUAL_METHODS = new Set(['equal', 'strictEqual'])
const NOT_EQUAL_METHODS = new Set(['notEqual', 'notStrictEqual'])
const DEEP_EQ_METHODS = new Set(['deepEqual', 'deepStrictEqual'])

function needsParensForEquality(expr) {
  if (
    ts.isBinaryExpression(expr) ||
    ts.isConditionalExpression(expr) ||
    ts.isArrowFunction(expr) ||
    ts.isYieldExpression(expr) ||
    ts.isSpreadElement(expr) ||
    ts.isAsExpression(expr)
  ) {
    return true
  }
  return false
}

function needsParensForMember(expr) {
  return !(
    ts.isIdentifier(expr) ||
    ts.isPropertyAccessExpression(expr) ||
    ts.isElementAccessExpression(expr) ||
    ts.isCallExpression(expr) ||
    ts.isParenthesizedExpression(expr) ||
    ts.isNonNullExpression(expr)
  )
}

function isArrayLikeType(checker, type) {
  if (!type) return false
  return (
    checker.isArrayType(type) ||
    checker.isTupleType(type) ||
    type.getSymbol()?.getName() === 'ReadonlyArray'
  )
}

function formatArg(expr, sf) {
  const raw = expr.getText(sf)
  return needsParensForEquality(expr) ? `(${raw})` : raw
}

function planReplacement(match) {
  const { node, sf, method, checker } = match
  if (!ts.isPropertyAccessExpression(node.expression) || !ts.isIdentifier(node.expression.expression)) {
    return { manual: `direct import call (${node.expression.getText(sf)}) requires manual import update` }
  }
  if (node.arguments.length < 2 || node.arguments.length > 3) {
    return { manual: `unexpected argument count (${node.arguments.length})` }
  }
  if (node.arguments.some(arg => ts.isSpreadElement(arg))) {
    return { manual: 'spread argument cannot be safely rewritten' }
  }

  const ns = node.expression.expression.getText(sf)
  const [lhs, rhs, msg] = node.arguments
  const msgSuffix = msg ? `, ${msg.getText(sf)}` : ''

  if (EQUAL_METHODS.has(method)) {
    return { text: `${ns}.ok(${formatArg(lhs, sf)} === ${formatArg(rhs, sf)}${msgSuffix})` }
  }
  if (NOT_EQUAL_METHODS.has(method)) {
    return { text: `${ns}.ok(${formatArg(lhs, sf)} !== ${formatArg(rhs, sf)}${msgSuffix})` }
  }
  if (DEEP_EQ_METHODS.has(method) && ts.isArrayLiteralExpression(rhs)) {
    const lhsType = checker.getTypeAtLocation(lhs)
    if (isArrayLikeType(checker, lhsType)) {
      const lhsRaw = lhs.getText(sf)
      if (rhs.elements.length === 0) {
        const lhsTarget = needsParensForMember(lhs) ? `(${lhsRaw})` : lhsRaw
        return { text: `${ns}.equal(${lhsTarget}.length, 0${msgSuffix})` }
      }
      if (ts.isIdentifier(lhs) && rhs.elements.every(el => ts.isIdentifier(el))) {
        const checks = rhs.elements.map((el, i) => `${lhsRaw}[${i}] === ${el.getText(sf)}`)
        return { text: `${ns}.ok(${lhsRaw}.length === ${rhs.elements.length} && ${checks.join(' && ')}${msgSuffix})` }
      }
    }
  }
  return { manual: `assert.${method}(...) on DOM value cannot be safely auto-converted` }
}

function listTrackedFiles(root) {
  return execFileSync('git', ['ls-files'], { cwd: root, encoding: 'utf8' })
    .split('\n')
    .map(f => f.trim())
    .filter(Boolean)
}

export function fixDomNodeAsserts({ root, files = null, check = false } = {}) {
  const relFiles = files ?? listTrackedFiles(root)
  const { scanned, matches } = findDomNodeAssertCalls(root, relFiles)
  const editsByFile = new Map()
  const manual = []

  for (const match of matches) {
    const plan = planReplacement(match)
    if (plan.manual) {
      manual.push({
        file: match.file,
        line: match.line,
        method: match.method,
        reason: plan.manual,
        snippet: match.node.getText(match.sf).replace(/\s+/g, ' ').slice(0, 120),
      })
      continue
    }
    const list = editsByFile.get(match.file) ?? []
    list.push({
      start: match.node.getStart(match.sf),
      end: match.node.getEnd(),
      text: plan.text,
    })
    editsByFile.set(match.file, list)
  }

  let converted = 0
  let filesChanged = 0
  for (const [rel, edits] of editsByFile) {
    const abs = path.resolve(root, rel)
    const original = fs.readFileSync(abs, 'utf8')
    // Apply from end to start so character offsets stay exact.
    edits.sort((a, b) => b.start - a.start)
    let updated = original
    for (const edit of edits) {
      updated = updated.slice(0, edit.start) + edit.text + updated.slice(edit.end)
    }
    if (updated !== original) {
      converted += edits.length
      filesChanged += 1
      if (!check) fs.writeFileSync(abs, updated, 'utf8')
    }
  }

  return { scanned, totalMatches: matches.length, converted, filesChanged, manual }
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)
if (isMain) {
  let root = process.cwd()
  let check = false
  for (let i = 2; i < process.argv.length; i++) {
    const arg = process.argv[i]
    if (arg === '--check') check = true
    else if (arg === '--root' && process.argv[i + 1]) root = path.resolve(process.argv[++i])
    else {
      console.error(`Usage: fix-dom-node-assert.mjs [--check] [--root <dir>]`)
      process.exit(1)
    }
  }
  const res = fixDomNodeAsserts({ root, check })
  console.log(
    `fix-dom-node-assert: scanned=${res.scanned} matches=${res.totalMatches} converted=${res.converted} files=${res.filesChanged} manual=${res.manual.length}${check ? ' (check only)' : ''}`,
  )
  for (const m of res.manual) {
    console.error(`MANUAL: ${m.file}:${m.line}: ${m.reason} :: ${m.snippet}`)
  }
  if (res.manual.length > 0) process.exit(2)
  if (check && res.converted > 0) process.exit(1)
}
