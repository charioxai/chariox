// The pinned snapshot hashes in the protocol tests are for one protocol pair; fixtures/protocol-hash-pins.json records which.
// `pnpm protocol:rehash` rewrites the hashes and the pins after a bump. The generator check and the rule check share this message.
export const HASH_PINS_PATH = 'fixtures/protocol-hash-pins.json'
export const CLIENT_WIRE_MANIFEST_PATH = 'apps/kernel/tests/client-wire/manifest.json'
export const CLIENT_WIRE_UPDATE_COMMAND = 'CHARIOX_UPDATE_CLIENT_WIRE=1 cargo test --locked -p chariox-kernel --test client_wire'

const isValidU32Version = value => Number.isInteger(value) && value > 0 && value <= 0xffffffff

export function parseHashPins(pinsText) {
  let pins
  try { pins = JSON.parse(pinsText ?? '') } catch {
    throw new Error(`${HASH_PINS_PATH} is missing, unreadable or malformed; restore its known baseline before running pnpm protocol:rehash`)
  }
  if (!pins || Array.isArray(pins) || typeof pins !== 'object'
      || Object.keys(pins).sort().join(',') !== 'local,relayPeer'
      || !isValidU32Version(pins.local) || !isValidU32Version(pins.relayPeer)) {
    throw new Error(`${HASH_PINS_PATH} must contain only valid local and relayPeer u32 versions; restore its known baseline before running pnpm protocol:rehash`)
  }
  return pins
}

// null when the pins match the protocol, else the sentence that names the command.
export function hashPinsProblem(pinsText, local, relayPeer) {
  let pins
  try { pins = parseHashPins(pinsText) } catch (failure) { return failure.message }
  if (pins.local === local && pins.relayPeer === relayPeer) return null
  return `the protocol is ${local}/${relayPeer} but the snapshot hashes in the protocol tests are pinned for ${pins.local}/${pins.relayPeer}; run pnpm protocol:rehash`
}

export function parseClientWireManifest(manifestText) {
  let manifest
  try { manifest = JSON.parse(manifestText ?? '') } catch {
    throw new Error(`${CLIENT_WIRE_MANIFEST_PATH} is missing, unreadable or malformed; renew it with: ${CLIENT_WIRE_UPDATE_COMMAND}`)
  }
  if (!manifest || Array.isArray(manifest) || typeof manifest !== 'object' || !isValidU32Version(manifest.local_protocol)) {
    throw new Error(`${CLIENT_WIRE_MANIFEST_PATH} must contain a valid local_protocol u32 version; renew it with: ${CLIENT_WIRE_UPDATE_COMMAND}`)
  }
  return manifest
}

// null when apps/kernel/tests/client-wire/manifest.json records the current local protocol,
// else one plain sentence naming the file, both numbers and the renewal command.
export function clientWireManifestProblem(manifestText, local) {
  let manifest
  try { manifest = parseClientWireManifest(manifestText) } catch (failure) { return failure.message }
  if (manifest.local_protocol === local) return null
  return `${CLIENT_WIRE_MANIFEST_PATH} records local_protocol ${manifest.local_protocol}, but the code is at ${local}; renew it with: ${CLIENT_WIRE_UPDATE_COMMAND}`
}
