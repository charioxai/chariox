import { createHash, createPrivateKey, createPublicKey, sign as cryptoSign, verify as cryptoVerify, type KeyObject } from "node:crypto";

// RFC 8410 DER prefixes for raw 32-byte Ed25519 keys (matches chariox-app-package keygen).
const ED25519_PKCS8_PREFIX = Buffer.from("302e020100300506032b657004220420", "hex");
const ED25519_SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

/** Deterministic canonical JSON (RFC 8785 key ordering for plain JSON objects/arrays/primitives). */
export function canonicalJson(value: unknown): string {
  if (value === null || typeof value === "boolean") return JSON.stringify(value);
  if (typeof value === "number") {
    if (!Number.isFinite(value)) throw new Error("canonicalJson: non-finite number");
    return JSON.stringify(Object.is(value, -0) ? 0 : value);
  }
  if (typeof value === "string") return JSON.stringify(value);
  if (Array.isArray(value)) return `[${value.map(item => canonicalJson(item)).join(",")}]`;
  if (typeof value === "object") {
    const entries = Object.entries(value as Record<string, unknown>)
      .filter(([, v]) => v !== undefined)
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
    return `{${entries.map(([k, v]) => `${JSON.stringify(k)}:${canonicalJson(v)}`).join(",")}}`;
  }
  throw new Error(`canonicalJson: unsupported type ${typeof value}`);
}

export function sha256Hex(bytes: Uint8Array): string {
  return createHash("sha256").update(bytes).digest("hex");
}

export function loadEd25519PrivateKey(rawBytes: Buffer): KeyObject {
  if (rawBytes.length === 32) {
    return createPrivateKey({ key: Buffer.concat([ED25519_PKCS8_PREFIX, rawBytes]), format: "der", type: "pkcs8" });
  }
  const text = rawBytes.toString("utf8").trim();
  if (text.startsWith("-----BEGIN")) {
    return createPrivateKey({ key: text, format: "pem" });
  }
  throw new Error(`unsupported Ed25519 private key format (${rawBytes.length} bytes; expected 32 raw bytes or PEM)`);
}

export function loadEd25519PublicKeyFromBase64(publicKeyBase64: string): KeyObject {
  const raw = Buffer.from(publicKeyBase64.trim(), "base64");
  if (raw.length !== 32) {
    throw new Error(`Ed25519 public key must be 32 bytes (got ${raw.length})`);
  }
  return createPublicKey({ key: Buffer.concat([ED25519_SPKI_PREFIX, raw]), format: "der", type: "spki" });
}

export function signEd25519Base64(payload: Uint8Array, privateKey: KeyObject): string {
  return cryptoSign(null, Buffer.from(payload), privateKey).toString("base64");
}

export function verifyEd25519Base64(payload: Uint8Array, signatureBase64: string, publicKey: KeyObject): boolean {
  const sig = Buffer.from(signatureBase64.trim(), "base64");
  if (sig.length !== 64) return false;
  return cryptoVerify(null, Buffer.from(payload), publicKey, sig);
}
