// The lines of a Rust file that decide what goes on the wire: public struct fields, enum variants, the fields inside a variant (no `pub`
// there) and serde attributes. Each carries its container path, so a field that moves inside its type or a variant that is reordered
// is the same shape, and the same field name in another type is not. Widening a field's Rust visibility (`pub(crate)` -> `pub`) does not
// change the wire format and produces the same shape key; type paths are preserved verbatim so switching types is always caught.
import { productionSource } from './rust-production-source.mjs'

const FIELD = /^pub(?:\([^)]*\))?\s+[a-z_]\w*\s*:(?!:)/
const VARIANT = /^[A-Z]\w*\s*(?:,|\(|\{|=|$)/
const VARIANT_FIELD = /^[a-z_]\w*\s*:(?!:)/
const SERDE = /^#\[serde\(/

// Normalize whitespace and Rust-only visibility (`pub(crate)` -> `pub`) on a field/variant line.
function normalizeWireLine(line) {
  return line
    .replace(/\s+/g, ' ')
    .replace(/^pub\([^)]*\)\s+/, 'pub ')
}

function opened(line, top) {
  const type = /\b(enum|struct)\s+([A-Za-z_]\w*)/.exec(line)
  if (type) return { kind: type[1], name: type[2] }
  const variant = top?.kind === 'enum' ? /^([A-Z]\w*)/.exec(line) : null
  return variant ? { kind: 'variant', name: variant[1] } : { kind: 'other', name: '' }
}

export function wireShapes(source, path) {
  const raw = source.split('\n')
  const shapes = []
  const stack = []
  productionSource(source, path).split('\n').forEach((codeLine, i) => {
    const line = codeLine.trim()
    const top = stack.at(-1)
    const path = stack.filter(c => c.name).map(c => c.name).join('::')
    const wire = SERDE.test(line) || (top?.kind === 'struct' && FIELD.test(line)) || (top?.kind === 'enum' && VARIANT.test(line)) || (top?.kind === 'variant' && VARIANT_FIELD.test(line))
    if (wire) shapes.push({ key: `${path}|${SERDE.test(line) ? raw[i].trim() : normalizeWireLine(line)}`, line: i + 1, text: raw[i].trim() })
    for (const c of line) {
      if (c === '{') stack.push(opened(line, stack.at(-1)))
      else if (c === '}') stack.pop()
    }
  })
  return shapes
}

// Whether production source declares a struct, enum or type alias named `typeName` (re-exports like `pub use` return false).
export function declaresType(source, path, typeName) {
  return new RegExp(`\\b(?:struct|enum|type)\\s+${typeName}\\b`).test(productionSource(source, path))
}

// Canonical wire shape (kind + leading #[serde(...)] + member fields/variants) of one struct/enum named `typeName`,
// or null when the file does not declare it. Used to verify a moved kernel type kept its exact serialized shape.
export function declarationWireShape(source, path, typeName) {
  const raw = source.split('\n')
  const codeLines = productionSource(source, path).split('\n')
  const declRe = new RegExp(`\\b(struct|enum)\\s+${typeName}\\b`)
  const stack = []
  let pendingSerde = []
  let captureDepth = -1
  let captured = null

  for (let i = 0; i < codeLines.length; i++) {
    const line = codeLines[i].trim()
    const rawLine = raw[i].trim()
    if (captureDepth < 0) {
      if (SERDE.test(line)) {
        pendingSerde.push(rawLine)
      } else if (declRe.test(line)) {
        const kind = declRe.exec(line)[1]
        captured = [`decl:${kind} ${typeName}`, ...pendingSerde.map(s => `attr:${s}`)]
        pendingSerde = []
        if (line.includes('{')) {
          captureDepth = stack.length
        } else {
          // Tuple or unit struct/enum (e.g. `pub struct Foo(pub u32);` or `pub struct Foo;`): collect through `;`.
          let sig = line
          for (let j = i + 1; !sig.includes(';') && j < codeLines.length; j++) sig += ' ' + codeLines[j].trim()
          const body = sig.slice(sig.indexOf(typeName) + typeName.length).replace(/\s+/g, ' ').replace(/\bpub\([^)]*\)\s+/g, 'pub ').trim()
          captured.push(`body:${body}`)
          return captured.sort()
        }
      } else if (line && !line.startsWith('#[')) {
        pendingSerde = []
      }
    } else {
      const top = stack.at(-1)
      const relPath = stack.slice(captureDepth).filter(c => c.name).map(c => c.name).join('::')
      const wire = SERDE.test(line) || (top?.kind === 'struct' && FIELD.test(line)) || (top?.kind === 'enum' && VARIANT.test(line)) || (top?.kind === 'variant' && VARIANT_FIELD.test(line))
      if (wire) captured.push(`${relPath}|${SERDE.test(line) ? rawLine : normalizeWireLine(line)}`)
    }
    for (const c of line) {
      if (c === '{') stack.push(opened(line, stack.at(-1)))
      else if (c === '}') {
        stack.pop()
        if (captureDepth >= 0 && stack.length === captureDepth) return captured.sort()
      }
    }
  }
  return null
}

// The value of `const NAME: u32 = 123;` in a file, or null.
export function u32Constant(source, name) {
  const m = new RegExp(`\\bconst\\s+${name}\\s*:\\s*u32\\s*=\\s*(\\d[\\d_]*)\\s*;`).exec(productionSource(source))
  return m ? Number(m[1].replace(/_/g, '')) : null
}
