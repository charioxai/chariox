// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared models reach the browser and account services through their platform ports.
import { readFileSync, readdirSync } from "node:fs"
import { dirname, join, resolve, sep } from "node:path"
import { fileURLToPath } from "node:url"
import ts from "typescript"

const script = fileURLToPath(import.meta.url)
const apps = resolve(dirname(script), "../apps") + sep
const pageGlobals = new Set(["location", "localStorage", "sessionStorage"])
const globalObjects = new Set(["window", "document", "globalThis", "self", "top", "parent"])
const serviceRoute = /^\/(?:dashboard|browser\/relay[^/]*)(?:\/|$)/

export function violations(fileName, sourceText) {
  const source = ts.createSourceFile(fileName, sourceText, ts.ScriptTarget.Latest, true)
  const errors = []
  function report(node, rule, name) {
    const { line, character } = source.getLineAndCharacterOfPosition(node.getStart(source))
    errors.push(`${fileName}:${line + 1}:${character + 1} ${rule}: use a platform port for ${name}`)
  }
  function checkSpecifier(node) {
    if (!node || !ts.isStringLiteralLike(node)) return
    const name = node.text
    if (name.startsWith("@chariox-cloud/") || (name.startsWith(".") && resolve(dirname(fileName), name).startsWith(apps))) {
      report(node, "platform-import", name)
    }
  }
  function visit(node) {
    if ((ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) && node.moduleSpecifier) checkSpecifier(node.moduleSpecifier)
    else if (ts.isCallExpression(node) && (node.expression.kind === ts.SyntaxKind.ImportKeyword || (ts.isIdentifier(node.expression) && node.expression.text === "require"))) checkSpecifier(node.arguments[0])
    else if (ts.isStringLiteralLike(node) && serviceRoute.test(node.text) && !/\.test\.tsx?$/.test(fileName)) report(node, "cloud-path", node.text)
    else if (ts.isIdentifier(node) && pageGlobals.has(node.text) && isFreeReference(node)) report(node, "browser-global", node.text)
    else if (ts.isPropertyAccessExpression(node) && isGlobalMember(node.expression, node.name.text)) report(node, "browser-global", node.name.text)
    else if (ts.isElementAccessExpression(node) && ts.isStringLiteralLike(node.argumentExpression) && isGlobalMember(node.expression, node.argumentExpression.text)) report(node, "browser-global", node.argumentExpression.text)
    ts.forEachChild(node, visit)
  }
  visit(source)
  return errors
}

function isGlobalMember(object, member) {
  if (member === "cookie") return isDocument(object)
  return pageGlobals.has(member) && ts.isIdentifier(object) && globalObjects.has(object.text)
}

function isDocument(node) {
  if (ts.isIdentifier(node)) return node.text === "document"
  return ts.isPropertyAccessExpression(node) && node.name.text === "document" && ts.isIdentifier(node.expression) && globalObjects.has(node.expression.text)
}

// A bare `location` that names the page global, not a property, key or attribute of the same name.
function isFreeReference(node) {
  const parent = node.parent
  if (ts.isPropertyAccessExpression(parent)) return parent.expression === node
  if (ts.isQualifiedName(parent)) return parent.left === node
  if (ts.isPropertyAssignment(parent) || ts.isPropertySignature(parent) || ts.isPropertyDeclaration(parent)
    || ts.isMethodDeclaration(parent) || ts.isMethodSignature(parent) || ts.isGetAccessor(parent) || ts.isSetAccessor(parent)
    || ts.isEnumMember(parent) || ts.isJsxAttribute(parent)) return parent.name !== node
  if (ts.isBindingElement(parent)) return parent.propertyName !== node && parent.name !== node
  return true
}

function sourceFiles(dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap(entry => {
    const path = join(dir, entry.name)
    if (entry.isDirectory()) return sourceFiles(path)
    return /\.(?:[cm]?[jt]s|[jt]sx)$/.test(entry.name) && !entry.name.endsWith(".d.ts") ? [path] : []
  })
}

if (process.argv[1] && resolve(process.argv[1]) === script) {
  const errors = sourceFiles(process.argv[2] ?? "src").flatMap(file => violations(file, readFileSync(file, "utf8")))
  if (errors.length) {
    console.error(errors.join("\n"))
    process.exitCode = 1
  }
}
