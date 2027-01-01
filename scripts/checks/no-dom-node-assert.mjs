// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// AGENTS.md / web tests (row 622 / 2626): a failing assert.equal or assert.deepEqual on a JSDOM/DOM
// node formats the whole DOM graph via util.inspect and has used 47-83 GiB of host memory on a single
// assertion failure. Forbid passing DOM nodes, documents, windows, or node collections to equality
// assertions in UI tests; compare boolean presence with assert.ok(!node) or assert.ok(a === b), or
// compare primitive text/attribute values instead.
import { existsSync } from 'node:fs'
import path from 'node:path'
import ts from 'typescript'
import { excludedWebSources, isCloudRepo } from '../lib/ui-style-sources.mjs'

const SCOPE = /^(?:apps\/web|apps\/ui|packages\/ui-shell|packages\/ui-web-platform)\/(?:.*(?:\.test|\.spec)|.*\/__tests__\/.+)\.(?:ts|tsx|js|mjs)$/
const ASSERT_MODULES = new Set(['assert', 'assert/strict', 'node:assert', 'node:assert/strict'])
const EQUAL_METHODS = new Set(['equal', 'strictEqual', 'notEqual', 'notStrictEqual'])
const DEEP_METHODS = new Set(['deepEqual', 'deepStrictEqual', 'notDeepEqual', 'notDeepStrictEqual'])
const FORBIDDEN_METHODS = new Set([...EQUAL_METHODS, ...DEEP_METHODS])

const DOM_TYPE_NAMES = new Set([
  'Node',
  'Element',
  'HTMLElement',
  'SVGElement',
  'MathMLElement',
  'Document',
  'DocumentFragment',
  'ShadowRoot',
  'Window',
  'NodeList',
  'NodeListOf',
  'HTMLCollection',
  'HTMLCollectionOf',
])

const DOM_CALL_METHODS = new Set([
  'querySelector',
  'querySelectorAll',
  'getElementById',
  'getElementsByClassName',
  'getElementsByTagName',
  'getElementsByTagNameNS',
  'getElementsByName',
  'closest',
  'createElement',
  'createElementNS',
  'createTextNode',
  'createDocumentFragment',
  'elementFromPoint',
  'elementsFromPoint',
])

const DOM_PROPS = new Set([
  'activeElement',
  'documentElement',
  'shadowRoot',
  'ownerDocument',
  'contentDocument',
  'contentWindow',
])

function assertBindings(sf) {
  const namespaces = new Set(['assert'])
  const direct = new Map()
  for (const stmt of sf.statements) {
    if (!ts.isImportDeclaration(stmt) || !ts.isStringLiteral(stmt.moduleSpecifier)) continue
    if (!ASSERT_MODULES.has(stmt.moduleSpecifier.text)) continue
    const clause = stmt.importClause
    if (!clause) continue
    if (clause.name) namespaces.add(clause.name.text)
    if (clause.namedBindings) {
      if (ts.isNamespaceImport(clause.namedBindings)) {
        namespaces.add(clause.namedBindings.name.text)
      } else if (ts.isNamedImports(clause.namedBindings)) {
        for (const spec of clause.namedBindings.elements) {
          const imported = (spec.propertyName ?? spec.name).text
          if (FORBIDDEN_METHODS.has(imported)) direct.set(spec.name.text, imported)
        }
      }
    }
  }
  return { namespaces, direct }
}

function forbiddenMethod(call, bindings) {
  const expr = call.expression
  if (ts.isPropertyAccessExpression(expr) && ts.isIdentifier(expr.expression)) {
    const method = expr.name.text
    if (bindings.namespaces.has(expr.expression.text) && FORBIDDEN_METHODS.has(method)) return method
  }
  if (ts.isIdentifier(expr)) {
    return bindings.direct.get(expr.text) ?? null
  }
  return null
}

const DOM_DECL_FILE = /(?:[\\/]lib\.dom(?:\.[^\\/]+)?\.d\.ts$|@types[\\/]jsdom[\\/])/

function isDomSymbol(sym) {
  if (!sym || !DOM_TYPE_NAMES.has(sym.getName())) return false
  const decls = sym.getDeclarations?.() ?? []
  return decls.some(decl => DOM_DECL_FILE.test(decl.getSourceFile().fileName))
}

function isArrayOrTupleType(checker, type) {
  return checker.isArrayType(type) || checker.isTupleType(type) || type.getSymbol()?.getName() === 'ReadonlyArray'
}

function isDomType(checker, type, seen = new Set()) {
  if (!type || seen.has(type)) return false
  seen.add(type)
  if (type.isUnionOrIntersection()) return type.types.some(part => isDomType(checker, part, seen))
  const sym = type.getSymbol() ?? type.aliasSymbol
  if (isDomSymbol(sym)) return true
  if (type.isClassOrInterface?.()) {
    for (const base of checker.getBaseTypes(type)) {
      if (isDomType(checker, base, seen)) return true
    }
  }
  if (isArrayOrTupleType(checker, type)) {
    return checker.getTypeArguments(type).some(arg => isDomType(checker, arg, seen))
  }
  return false
}

function containsDomTypeDeep(checker, type, depth = 0, seen = new Set()) {
  if (!type || depth > 3 || seen.has(type)) return false
  seen.add(type)
  if (isDomType(checker, type)) return true
  if (type.isUnionOrIntersection()) return type.types.some(part => containsDomTypeDeep(checker, part, depth, seen))
  if (isArrayOrTupleType(checker, type)) {
    return checker.getTypeArguments(type).some(arg => containsDomTypeDeep(checker, arg, depth + 1, seen))
  }
  if (type.flags & ts.TypeFlags.Object) {
    const props = type.getProperties()
    if (props.length > 0 && props.length <= 20) {
      for (const prop of props) {
        const decl = prop.valueDeclaration ?? prop.declarations?.[0]
        if (!decl) continue
        const propType = checker.getTypeOfSymbolAtLocation(prop, decl)
        if (containsDomTypeDeep(checker, propType, depth + 1, seen)) return true
      }
    }
  }
  return false
}

function isUntypedExpr(checker, node) {
  const type = checker.getTypeAtLocation(node)
  return Boolean(type.flags & (ts.TypeFlags.Any | ts.TypeFlags.Unknown))
}

function looksLikeDomExpr(checker, node, deep = false) {
  if (!node) return false
  if (ts.isParenthesizedExpression(node) || ts.isNonNullExpression(node) || ts.isAsExpression(node)) {
    return looksLikeDomExpr(checker, node.expression, deep)
  }
  if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression)) {
    if (DOM_CALL_METHODS.has(node.expression.name.text) && isUntypedExpr(checker, node)) return true
  }
  if (ts.isPropertyAccessExpression(node) && DOM_PROPS.has(node.name.text) && isUntypedExpr(checker, node)) {
    return true
  }
  if (ts.isArrayLiteralExpression(node)) {
    return node.elements.some(el => ts.isSpreadElement(el) ? looksLikeDomExpr(checker, el.expression, deep) : looksLikeDomExpr(checker, el, deep))
  }
  if (deep && ts.isObjectLiteralExpression(node)) {
    return node.properties.some(prop => ts.isPropertyAssignment(prop) && looksLikeDomExpr(checker, prop.initializer, deep))
  }
  return false
}

function createWebTestProgram(root, targetRelFiles) {
  const absTargets = targetRelFiles.map(rel => path.resolve(root, rel))
  for (const candidate of ['apps/web/tsconfig.json', 'packages/ui-shell/tsconfig.json']) {
    const tsconfigPath = path.resolve(root, candidate)
    if (!existsSync(tsconfigPath)) continue
    const config = ts.readConfigFile(tsconfigPath, ts.sys.readFile)
    if (config.error) continue
    const parsed = ts.parseJsonConfigFileContent(config.config, ts.sys, path.dirname(tsconfigPath))
    const fileSet = new Set(parsed.fileNames.map(f => path.resolve(f)))
    for (const f of absTargets) fileSet.add(f)
    return ts.createProgram([...fileSet], { ...parsed.options, allowJs: true, noEmit: true, skipLibCheck: true })
  }
  return ts.createProgram(absTargets, {
    target: ts.ScriptTarget.ESNext,
    module: ts.ModuleKind.NodeNext,
    moduleResolution: ts.ModuleResolutionKind.NodeNext,
    jsx: ts.JsxEmit.ReactJSX,
    lib: ['lib.esnext.d.ts', 'lib.dom.d.ts', 'lib.dom.iterable.d.ts'],
    allowJs: true,
    noEmit: true,
    skipLibCheck: true,
  })
}

export function findDomNodeAssertCalls(root, relFiles) {
  const targets = relFiles.filter(file => SCOPE.test(file))
  if (targets.length === 0) return { scanned: 0, matches: [] }
  const targetAbsToRel = new Map(targets.map(rel => [path.resolve(root, rel), rel]))
  const program = createWebTestProgram(root, targets)
  const checker = program.getTypeChecker()
  const matches = []

  for (const sf of program.getSourceFiles()) {
    const rel = targetAbsToRel.get(path.resolve(sf.fileName))
    if (!rel) continue
    const bindings = assertBindings(sf)
    const visit = node => {
      if (ts.isCallExpression(node) && node.arguments.length >= 2) {
        const method = forbiddenMethod(node, bindings)
        if (method) {
          const isDeep = DEEP_METHODS.has(method)
          for (let i = 0; i < 2; i++) {
            const arg = node.arguments[i]
            const type = checker.getTypeAtLocation(arg)
            const typedDom = isDeep ? containsDomTypeDeep(checker, type) : isDomType(checker, type)
            const fallbackDom = !typedDom && looksLikeDomExpr(checker, arg, isDeep)
            if (typedDom || fallbackDom) {
              const line = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1
              const typeLabel = typedDom ? checker.typeToString(type) : 'DOM node'
              matches.push({ file: rel, line, method, typeLabel, sf, node, checker })
              break
            }
          }
        }
      }
      ts.forEachChild(node, visit)
    }
    visit(sf)
  }
  return { scanned: targets.length, matches }
}

export function scanDomNodeAsserts(root, relFiles) {
  const { scanned, matches } = findDomNodeAssertCalls(root, relFiles)
  if (scanned === 0) {
    return [{
      file: 'scripts/checks/no-dom-node-assert.mjs',
      line: 1,
      what: 'no-dom-node-assert scanned 0 UI test files (check scope/paths; a rule may never silently scan nothing)',
    }]
  }
  return matches.map(({ file, line, method, typeLabel }) => ({
    file,
    line,
    what: `assert.${method} compares a DOM value (${typeLabel}); a failing assert formats the whole DOM tree`,
  }))
}

export default {
  name: 'no-dom-node-assert',
  ratchet: 'none',
  rule: 'AGENTS.md: never pass a DOM/JSDOM node to assert.equal or assert.deepEqual in UI tests',
  rootFix: 'use assert.ok(!node) or assert.ok(a === b), or compare primitive text/attribute values (.textContent, .getAttribute(...))',
  scan(ctx) {
    const excluded = isCloudRepo(ctx) ? excludedWebSources(ctx) : new Set()
    const files = excluded.size ? ctx.files.filter(f => !excluded.has(f)) : ctx.files
    return scanDomNodeAsserts(ctx.root, files)
  },
}
