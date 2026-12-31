// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { u32Constant } from '../lib/rust-wire-shapes.mjs'
import { CLIENT_WIRE_MANIFEST_PATH, HASH_PINS_PATH, clientWireManifestProblem, hashPinsProblem } from '../lib/protocol-hash-pins.mjs'
import { rustCode } from '../lib/rust-production-source.mjs'

// Protocol changes: a protocol bump re-pins the snapshot hashes in the protocol tests, with one command.
// State, not diff: the pins file names the protocol pair the hashes were last rewritten for, and it has to be the pair in the code.
const LOCAL = { files: ['apps/kernel/base/src/local/api/types.rs'], constant: 'LOCAL_DAEMON_PROTOCOL_VERSION' }
const RELAY_PEER = { files: ['apps/kernel/base/src/transport/relay_peer.rs'], constant: 'RELAY_PEER_PROTOCOL_VERSION' }
const PROTOCOL_SHAPES_DIR = 'apps/kernel/src/local/api/tests/protocol_shapes/'
const PROTOCOL_SHAPES_MOD = `${PROTOCOL_SHAPES_DIR}mod.rs`

function readConstant(ctx, { files, constant }) {
  for (const file of files) {
    const value = u32Constant(ctx.read(file) ?? '', constant)
    if (value !== null) return value
  }
  return null
}

// Every .rs file directly under protocol_shapes/ (other than mod.rs) must be declared in mod.rs
// via `mod <stem>;` or `#[path = "<stem>.rs"] mod ...;`, otherwise its protocol pin tests never run.
function unnamedProtocolShapeFiles(ctx) {
  const shapeFiles = ctx.files.filter(
    file =>
      file.startsWith(PROTOCOL_SHAPES_DIR)
      && file.endsWith('.rs')
      && file !== PROTOCOL_SHAPES_MOD
      && !file.slice(PROTOCOL_SHAPES_DIR.length).includes('/'),
  )
  if (!shapeFiles.length) return []
  const modSource = ctx.read(PROTOCOL_SHAPES_MOD)
  if (modSource === null) {
    return shapeFiles.map(file => ({
      file,
      line: 1,
      what: `protocol shape test file has no ${PROTOCOL_SHAPES_MOD} declaring it so its tests never run`,
    }))
  }
  const code = rustCode(modSource)
  const declaredMods = new Set()
  const declaredPaths = new Set()
  const pat = /(?:(#\[\s*path\s*=\s*"([^"\n]+)"\s*\])\s*(?:#\[[^\]]*\]\s*)*)?\b(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_]\w*)\s*;/g
  for (const match of modSource.matchAll(pat)) {
    const modIndex = match.index + match[0].lastIndexOf('mod')
    if (code[modIndex] !== 'm') continue
    if (match[1] && code[match.index] === '#') declaredPaths.add(match[2])
    else declaredMods.add(match[3])
  }
  const findings = []
  for (const file of shapeFiles) {
    const basename = file.slice(PROTOCOL_SHAPES_DIR.length)
    const stem = basename.slice(0, -3)
    if (!declaredMods.has(stem) && !declaredPaths.has(basename)) {
      findings.push({
        file,
        line: 1,
        what: `protocol shape test file is not declared in ${PROTOCOL_SHAPES_MOD} so its tests never run`,
      })
    }
  }
  return findings
}

export default {
  name: 'protocol-hashes-rehashed',
  ratchet: 'diff',
  rule: 'AGENTS.md "Protocol changes": a bump updates the snapshot and hash tests',
  rootFix: 'run pnpm protocol:rehash (through cargo-slot.sh like any cargo job) and commit the rewritten tests and fixtures/protocol-hash-pins.json (declare every protocol_shapes/*.rs file in mod.rs, and renew apps/kernel/tests/client-wire/manifest.json with CHARIOX_UPDATE_CLIENT_WIRE=1 cargo test --locked -p chariox-kernel --test client_wire)',
  scan(ctx) {
    const [local, relayPeer] = [LOCAL, RELAY_PEER].map(spec => readConstant(ctx, spec))
    if (local === null || relayPeer === null) return []
    const findings = []
    const problem = hashPinsProblem(ctx.read(HASH_PINS_PATH), local, relayPeer)
    if (problem) findings.push({ file: HASH_PINS_PATH, line: 1, what: problem })
    if (ctx.read('apps/kernel/tests/client_wire.rs') !== null || ctx.read(CLIENT_WIRE_MANIFEST_PATH) !== null) {
      const clientWireProblem = clientWireManifestProblem(ctx.read(CLIENT_WIRE_MANIFEST_PATH), local)
      if (clientWireProblem) findings.push({ file: CLIENT_WIRE_MANIFEST_PATH, line: 1, what: clientWireProblem })
    }
    findings.push(...unnamedProtocolShapeFiles(ctx))
    return findings
  },
}
