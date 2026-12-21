// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { decodeDisplayEvent } from "./relay-display-event.js"
import { decodeTerminalOutput } from "./relay-terminal-output.js"

const relayNonceLength = 12
const utf8Encoder = new TextEncoder()
const utf8Decoder = new TextDecoder("utf-8", { fatal: true })
const relayInfo = bytesToArrayBuffer(utf8Encoder.encode("chariox-relay-v1"))

export type EncryptedRelayPayload = {
  readonly sender_public_key: string
  readonly nonce: string
  readonly ciphertext: string
}

/** socket-local CXR1 bytes; the JSON wire shape stays unchanged. */
export type ReceivedEncryptedRelayPayload = Omit<EncryptedRelayPayload, "ciphertext"> & {
  readonly ciphertext: Uint8Array<ArrayBuffer>
}
export type DecryptableRelayPayload = EncryptedRelayPayload | ReceivedEncryptedRelayPayload

export type RelayKeypair = {
  readonly privateKey: CryptoKey
  readonly publicKeyBase64: string
}

export async function createRelayKeypair(extractable = false): Promise<RelayKeypair> {
  const keypair = await crypto.subtle.generateKey(
    { name: "ECDH", namedCurve: "P-256" },
    extractable,
    ["deriveBits"],
  ) as CryptoKeyPair
  const publicKey = await crypto.subtle.exportKey("raw", keypair.publicKey)
  return {
    privateKey: keypair.privateKey,
    publicKeyBase64: bytesToBase64(new Uint8Array(publicKey)),
  }
}

export async function encryptRelayPayload(
  peerPublicKeyBase64: string,
  plaintext: string,
): Promise<{ readonly keypair: RelayKeypair; readonly payload: EncryptedRelayPayload }> {
  const keypair = await createRelayKeypair()
  const payload = await encryptRelayPayloadWithKeypair(peerPublicKeyBase64, keypair, plaintext)
  return { keypair, payload }
}

export async function encryptRelayPayloadWithKeypair(
  peerPublicKeyBase64: string,
  keypair: RelayKeypair,
  plaintext: string,
): Promise<EncryptedRelayPayload> {
  const key = await deriveRelayAesKey(keypair.privateKey, peerPublicKeyBase64)
  const nonce = crypto.getRandomValues(new Uint8Array(relayNonceLength))
  const ciphertext = await crypto.subtle.encrypt(
    { name: "AES-GCM", iv: bytesToArrayBuffer(nonce) },
    key,
    bytesToArrayBuffer(utf8Encoder.encode(plaintext)),
  )
  return {
    sender_public_key: keypair.publicKeyBase64,
    nonce: bytesToBase64(nonce),
    ciphertext: bytesToBase64(new Uint8Array(ciphertext)),
  }
}

export async function decryptRelayPayload(
  privateKey: CryptoKey,
  payload: DecryptableRelayPayload,
): Promise<string> {
  const bytes = await decryptRelayBytes(privateKey, payload)
  const terminal = decodeTerminalOutput(bytes)
  return terminal ? JSON.stringify(terminal) : utf8Decoder.decode(bytes)
}

/** Display and terminal output events carry metadata followed by raw bytes. */
export async function decryptRelayEvent(
  privateKey: CryptoKey,
  payload: DecryptableRelayPayload,
): Promise<unknown> {
  const bytes = await decryptRelayBytes(privateKey, payload)
  return decodeDisplayEvent(bytes) ?? decodeTerminalOutput(bytes, true) ?? JSON.parse(utf8Decoder.decode(bytes))
}

async function decryptRelayBytes(
  privateKey: CryptoKey,
  payload: DecryptableRelayPayload,
): Promise<Uint8Array> {
  const nonce = base64ToBytes(payload.nonce)
  if (nonce.byteLength !== relayNonceLength) {
    throw new Error("invalid relay nonce")
  }
  const key = await deriveRelayAesKey(privateKey, payload.sender_public_key)
  const plaintext = await crypto.subtle.decrypt(
    { name: "AES-GCM", iv: bytesToArrayBuffer(nonce) },
    key,
    typeof payload.ciphertext === "string"
      ? bytesToArrayBuffer(base64ToBytes(payload.ciphertext))
      : payload.ciphertext,
  )
  return new Uint8Array(plaintext)
}

// recipient-key lifetime, bounded peers, concurrent derivation.
// Nonextractable AES keys never leave this process. Every message still uses GCM.
const recipientKeys = new WeakMap<CryptoKey, Map<string, Promise<CryptoKey>>>()
const maxCachedPeers = 8
function deriveRelayAesKey(privateKey: CryptoKey, peerPublicKeyBase64: string): Promise<CryptoKey> {
  let peers = recipientKeys.get(privateKey)
  if (!peers) { peers = new Map(); recipientKeys.set(privateKey, peers) }
  const cached = peers.get(peerPublicKeyBase64)
  if (cached) {
    peers.delete(peerPublicKeyBase64); peers.set(peerPublicKeyBase64, cached)
    return cached
  }
  const derived = deriveUncachedRelayAesKey(privateKey, peerPublicKeyBase64)
  peers.set(peerPublicKeyBase64, derived)
  if (peers.size > maxCachedPeers) peers.delete(peers.keys().next().value!)
  void derived.catch(() => { if (peers.get(peerPublicKeyBase64) === derived) peers.delete(peerPublicKeyBase64) })
  return derived
}

async function deriveUncachedRelayAesKey(privateKey: CryptoKey, peerPublicKeyBase64: string): Promise<CryptoKey> {
  const peerPublicKey = await crypto.subtle.importKey(
    "raw",
    bytesToArrayBuffer(base64ToBytes(peerPublicKeyBase64)),
    { name: "ECDH", namedCurve: "P-256" },
    false,
    [],
  )
  const sharedSecret = await crypto.subtle.deriveBits(
    { name: "ECDH", public: peerPublicKey },
    privateKey,
    256,
  )
  const hkdfKey = await crypto.subtle.importKey("raw", sharedSecret, "HKDF", false, ["deriveKey"])
  return crypto.subtle.deriveKey(
    { name: "HKDF", hash: "SHA-256", salt: new ArrayBuffer(0), info: relayInfo },
    hkdfKey,
    { name: "AES-GCM", length: 256 },
    false,
    ["encrypt", "decrypt"],
  )
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = ""
  for (let index = 0; index < bytes.length; index += 16384) {
    binary += String.fromCharCode(...bytes.subarray(index, index + 16384))
  }
  return btoa(binary)
}

function base64ToBytes(value: string): Uint8Array {
  const binary = atob(value)
  const bytes = new Uint8Array(binary.length)
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index)
  }
  return bytes
}

function bytesToArrayBuffer(bytes: Uint8Array): ArrayBuffer {
  if (bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength && bytes.buffer instanceof ArrayBuffer) {
    return bytes.buffer
  }
  const buffer = new ArrayBuffer(bytes.byteLength)
  new Uint8Array(buffer).set(bytes)
  return buffer
}
