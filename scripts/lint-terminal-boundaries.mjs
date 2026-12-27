// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared models reach the browser and account services through their platform ports.
//
// Windows show the connection to a machine only through <KernelStatus> and never branch on it: a window that waits for its data
// also works while a machine is away. `connection-branch` flags a window that reads the connection state itself; the status
// indicator, the kernel choosers, terminal-os/data and tests may. Reads that existed before the rule are listed in
// terminal-connection-branch.baseline as "<file> <name> <how many>". A number that is too high fails too, so the list only shrinks.
import { readFileSync, readdirSync } from "node:fs"
import { basename, dirname, join, relative, resolve, sep } from "node:path"
import { fileURLToPath } from "node:url"
import ts from "typescript"

const script = fileURLToPath(import.meta.url)
const repo = resolve(dirname(script), "..")
const apps = join(repo, "apps") + sep
const windows = join(repo, "packages/ui-shell/src/terminal-os") + sep
const baselinePath = join(dirname(script), "terminal-connection-branch.baseline")
const connectionReaders = new Set(["kernel-status.tsx", "sidebar-kernel-chooser.tsx", "kernel-choices.tsx", "files-kernel-picker.tsx"])
const viewDataCalls = new Set(["send", "request", "requestKernel", "openViewLink", "pollWhileVisible", "watchSession"])
const viewActionCalls = new Set([
  "deleteAgent",
  "deleteRoom",
  "setInboxCardStateRequest",
  "setInboxMuteRequest",
  "pauseNotificationSubscriptionRequest",
  "setNotificationSubscriptionModeRequest",
  "changeNotificationSubscriberRequest",
  "removeNotificationSubscriptionRequest",
  "respondToInteractionRequest",
])
// UI-OPTIMISTIC-01: direct kernel mutation RPC payload keys forbidden in views outside terminal-os/data/.
const directKernelMutationKey = /^(?:Set|Update|Delete|Remove|Destroy|Hide|Pause|Cancel|Change|RespondTo|Edit|Rename|Archive|Revoke|Dismiss)[A-Z]/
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

function isWindow(fileName, { allowConnectionReaders = false } = {}) {
  const path = resolve(repo, fileName)
  return path.startsWith(windows) && !path.startsWith(join(windows, "data") + sep) && (allowConnectionReaders || !connectionReaders.has(basename(path)))
    && !/\.test\.tsx?$/.test(path) && !/^(?:[a-z-]*test-support|test-dom)\.tsx?$/.test(basename(path))
}

function calledName(node) {
  if (ts.isIdentifier(node.expression)) return node.expression.text
  if (ts.isPropertyAccessExpression(node.expression)) return node.expression.name.text
  return null
}

/** Where a view directly calls a blocking kernel mutation outside terminal-os/data/ (UI-OPTIMISTIC-01). */
export function viewActionViolations(fileName, sourceText) {
  if (!isWindow(fileName, { allowConnectionReaders: true })) return []
  const source = ts.createSourceFile(fileName, sourceText, ts.ScriptTarget.Latest, true, fileName.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS)
  const errors = []
  const report = (node, name) => {
    const { line, character } = source.getLineAndCharacterOfPosition(node.getStart(source))
    errors.push(`${fileName}:${line + 1}:${character + 1} view-action: ${name} changes kernel state from a view; route mutations through terminal-os/data/ actions (UI-OPTIMISTIC-01)`)
  }
  function visit(node) {
    if (ts.isCallExpression(node)) {
      const name = calledName(node)
      if (name !== null && viewDataCalls.has(name)) {
        for (const arg of node.arguments) {
          if (!ts.isObjectLiteralExpression(arg)) continue
          for (const prop of arg.properties) {
            if (!ts.isPropertyAssignment(prop) && !ts.isShorthandPropertyAssignment(prop)) continue
            const key = ts.isIdentifier(prop.name) || ts.isStringLiteralLike(prop.name) ? prop.name.text : null
            if (key !== null && directKernelMutationKey.test(key)) report(prop.name, key)
          }
        }
      }
      if (name !== null && viewActionCalls.has(name)) report(node.expression, name)
    }
    ts.forEachChild(node, visit)
  }
  visit(source)
  return errors
}

/** Where a window reads the connection state of a machine, as `{ line, column, name }`. */
export function connectionReads(fileName, sourceText) {
  if (!isWindow(fileName)) return []
  const source = ts.createSourceFile(fileName, sourceText, ts.ScriptTarget.Latest, true)
  const reads = []
  function visit(node) {
    const name = connectionRead(node, source)
    if (name) {
      const { line, character } = source.getLineAndCharacterOfPosition(node.getStart(source))
      reads.push({ line: line + 1, column: character + 1, name })
    }
    ts.forEachChild(node, visit)
  }
  visit(source)
  return reads
}

function connectionRead(node, source) {
  if (ts.isCallExpression(node)) {
    const callee = node.expression
    if (ts.isIdentifier(callee) && callee.text === "kernelConnectivity") return "kernelConnectivity"
    if (ts.isPropertyAccessExpression(callee) && callee.name.text === "status" && /(?:Link|^link)$/i.test(callee.expression.getText(source).split(".").at(-1))) return "link.status()"
    return null
  }
  if (ts.isPropertyAccessExpression(node) && node.name.text === "connectivity") return ".connectivity"
  if (ts.isBindingElement(node) && (node.propertyName ?? node.name).getText(source) === "connectivity") return ".connectivity"
  if (ts.isIdentifier(node) && node.text === "KernelConnectivity" && !ts.isImportSpecifier(node.parent)) return "KernelConnectivity"
  return null
}

/** What differs between the reads in `files` ([path, text] pairs) and the number `known` allows for each "<file> <name>". */
export function connectionErrors(files, known) {
  const found = new Map()
  for (const [file, text] of files) {
    const path = relative(repo, resolve(repo, file)).split(sep).join("/")
    for (const { line, column, name } of connectionReads(file, text)) {
      const entry = `${path} ${name}`
      found.set(entry, [...found.get(entry) ?? [], `${path}:${line}:${column}`])
    }
  }
  const errors = []
  for (const [entry, places] of found) {
    const allowed = known.get(entry) ?? 0
    if (places.length > allowed) errors.push(`${places.join(", ")} connection-branch: ${places.length} reads of ${entry.slice(entry.indexOf(" ") + 1)}, ${allowed} known; a window shows the connection through <KernelStatus> and waits for its data`)
  }
  for (const [entry, allowed] of known) {
    const count = found.get(entry)?.length ?? 0
    if (count < allowed) errors.push(`scripts/${basename(baselinePath)}: "${entry} ${allowed}" has ${count} reads left; ${count ? "lower the number" : "delete the line"}`)
  }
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
  const root = resolve(process.argv[2] ?? "src")
  const files = sourceFiles(root).map(file => [file, readFileSync(file, "utf8")])
  const known = readFileSync(baselinePath, "utf8").split("\n").filter(line => line && !line.startsWith("#") && resolve(repo, line.split(" ")[0]).startsWith(root + sep))
    .map(line => [line.slice(0, line.lastIndexOf(" ")), Number(line.slice(line.lastIndexOf(" ") + 1))])
  const errors = [
    ...files.flatMap(([file, text]) => violations(file, text)),
    ...files.flatMap(([file, text]) => viewActionViolations(file, text)),
    ...connectionErrors(files, new Map(known)),
  ]
  if (errors.length) {
    console.error(errors.join("\n"))
    process.exitCode = 1
  }
}
