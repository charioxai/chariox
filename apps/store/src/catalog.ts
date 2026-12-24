import { execFileSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import path from "node:path";
import {
  canonicalJson,
  loadEd25519PrivateKey,
  loadEd25519PublicKeyFromBase64,
  sha256Hex,
  signEd25519Base64,
  verifyEd25519Base64,
} from "./crypto.js";

export const STORE_CATALOG_SCHEMA = "chariox.store.catalog.v1";
export const MAX_ICON_BYTES = 16 * 1024;
export const DEFAULT_CATALOG_TTL_MS = 30 * 24 * 60 * 60 * 1000;

export interface StorePublisher {
  id: string;
  name: string;
  key_id: string;
}

export interface StoreTrustedKey {
  publisher_id: string;
  key_id: string;
  public_key_base64: string;
}

export interface StoreCatalogEntry {
  app_id: string;
  display_name: string;
  summary: string;
  description: string;
  category: string;
  version: string;
  publisher: StorePublisher;
  min_kernel_protocol: number;
  required_features: string[];
  runtime_engine: "wasm" | "node";
  package_url: string;
  package_sha256: string;
  package_bytes: number;
  icon_url: string | null;
  icon_sha256: string | null;
  icon_data_url: string | null;
  access_summary: string[];
}

export interface StoreCatalogV1 {
  schema: typeof STORE_CATALOG_SCHEMA;
  generated_at_ms: number;
  expires_at_ms: number;
  publisher: StorePublisher;
  apps: StoreCatalogEntry[];
}

export interface StoreMetadataOverride {
  display_name?: string;
  summary?: string;
  description?: string;
  category?: string;
  min_kernel_protocol?: number;
}

interface TarEntry {
  name: string;
  data: Buffer;
}

const DEFAULT_APP_METADATA: Record<string, StoreMetadataOverride> = {
  "com.chariox.todo": {
    summary: "Tasks, checklists, and reminders for your workspace",
    description: "Keep track of tasks, priorities, and reminders with local storage and agent collaboration.",
    category: "Productivity",
  },
  "com.chariox.documents": {
    summary: "Rich documents with live editing and agent co-authoring",
    description: "Create, edit, and organize documents with structured comments and user-selected file import.",
    category: "Productivity",
  },
  "com.chariox.excalidraw": {
    summary: "Hand-drawn diagrams, whiteboards, and architecture sketches",
    description: "Sketch diagrams and visual plans on an infinite canvas that both you and agents can read and update.",
    category: "Design",
  },
  "com.chariox.univer": {
    display_name: "Sheets",
    summary: "Spreadsheets, formulas, and structured tables",
    description: "Build and analyze spreadsheets with formulas, multiple sheets, and user-selected file import.",
    category: "Productivity",
  },
  "com.chariox.slack": {
    summary: "Slack notifications, replies, and reactions inside Chariox",
    description: "Triage Slack notifications, reply to threads, and add reactions through your connected Slack account.",
    category: "Communication",
  },
  "com.chariox.github": {
    summary: "Pull requests, reviews, checks, and repositories",
    description: "Inspect pull requests, CI checks, diffs, and issues across your GitHub repositories with agent assistance.",
    category: "Developer",
  },
};

const SAFE_ID_RE = /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$/;

export function isSafePathSegment(value: string): boolean {
  return SAFE_ID_RE.test(value) && !value.includes("..");
}

/** Parses standard POSIX ustar archives produced by chariox-app-package. */
export function extractTarEntries(archiveBytes: Buffer): Map<string, Buffer> {
  const entries = new Map<string, Buffer>();
  let offset = 0;
  while (offset + 512 <= archiveBytes.length) {
    const header = archiveBytes.subarray(offset, offset + 512);
    if (header.every(byte => byte === 0)) break;

    const rawName = readTarString(header, 0, 100);
    const prefix = readTarString(header, 345, 155);
    const fullName = (prefix ? `${prefix}/${rawName}` : rawName).replace(/^\.\//, "");
    const sizeOctal = readTarString(header, 124, 12).trim();
    const size = sizeOctal ? Number.parseInt(sizeOctal, 8) : 0;
    if (!Number.isFinite(size) || size < 0) {
      throw new Error(`invalid tar entry size for ${fullName}`);
    }
    const typeFlag = header[156];
    offset += 512;
    const dataEnd = offset + size;
    if (dataEnd > archiveBytes.length) {
      throw new Error(`truncated tar archive at entry ${fullName}`);
    }
    if (typeFlag === 0 || typeFlag === 48 /* '0' regular file */) {
      entries.set(fullName, archiveBytes.subarray(offset, dataEnd));
    }
    const padded = Math.ceil(size / 512) * 512;
    offset += padded;
  }
  return entries;
}

function readTarString(header: Buffer, start: number, length: number): string {
  const slice = header.subarray(start, start + length);
  const zero = slice.indexOf(0);
  return slice.subarray(0, zero === -1 ? length : zero).toString("utf8");
}

export function validateSvgIcon(svgBytes: Buffer): string {
  if (svgBytes.length === 0 || svgBytes.length > MAX_ICON_BYTES) {
    throw new Error(`SVG icon size out of bounds (${svgBytes.length} bytes; max ${MAX_ICON_BYTES})`);
  }
  const text = svgBytes.toString("utf8").trim();
  if (!text.startsWith("<svg") && !text.startsWith("<?xml")) {
    throw new Error("icon must be an SVG document");
  }
  const lower = text.toLowerCase();
  if (
    lower.includes("<script") ||
    lower.includes("javascript:") ||
    lower.includes("<foreignobject") ||
    /\son[a-z]+\s*=/.test(lower) ||
    /(?:xlink:)?href\s*=\s*["']\s*https?:/i.test(text)
  ) {
    throw new Error("SVG icon contains disallowed active or external content");
  }
  return `data:image/svg+xml;base64,${svgBytes.toString("base64")}`;
}

/** What an App says about its agent actions; app-package checks the shape when the App is built. */
interface AgentActionGroup {
  name: string;
  does: "read" | "change";
  labels?: string[];
  actions: string[];
}

interface ParsedManifest {
  appId: string;
  displayName?: string;
  version: string;
  icon?: string;
  tools?: string;
  uiActions?: string;
  agentActions?: AgentActionGroup[];
  publisher?: { id: string; name?: string; keyId: string };
  requiredFeatures?: string[];
  runtime?: { engine?: string };
  capabilities?: {
    network?: Array<{ origin?: string; methods?: string[] }>;
    tcp?: {
      allowedPorts?: number[];
      allowDynamicHosts?: boolean;
      dnsSrvPrefixes?: string[];
      requireTls?: boolean;
      allowStartTls?: boolean;
    };
    externalFiles?: string[];
    agents?: unknown[];
    clipboard?: string[];
    workflows?: unknown[];
    connections?: Array<{ generator?: string; actions?: string[] }>;
    eventRouting?: { generator?: string; incoming?: string[] };
    workspace?: { credential?: string };
    deviceCamera?: boolean;
  };
}

export function summarizeManifestAccess(manifest: ParsedManifest): string[] {
  const lines: string[] = ["Isolated App data stored on the chosen machine"];
  const caps = manifest.capabilities ?? {};
  if (Array.isArray(caps.externalFiles) && caps.externalFiles.length > 0) {
    lines.push("Files you explicitly choose to open or attach");
  }
  if (Array.isArray(caps.network) && caps.network.length > 0) {
    const origins = Array.from(
      new Set(
        caps.network
          .map(entry => {
            if (!entry.origin) return "";
            try {
              return new URL(entry.origin).host;
            } catch {
              return entry.origin;
            }
          })
          .filter(Boolean),
      ),
    );
    if (origins.length > 0) {
      lines.push(`Network access to ${origins.join(", ")}`);
    }
  }
  if (caps.tcp && typeof caps.tcp === "object") {
    const dynamic = caps.tcp.allowDynamicHosts === true;
    const ports = Array.from(
      new Set(
        (Array.isArray(caps.tcp.allowedPorts) ? caps.tcp.allowedPorts : []).filter(
          (port): port is number => typeof port === "number" && Number.isInteger(port) && port >= 1 && port <= 65535,
        ),
      ),
    ).sort((a, b) => a - b);
    if (dynamic) {
      if (ports.length === 0) {
        lines.push("Looks up DNS records for any server");
      } else {
        const suffix = ports.length === 1 ? `port ${ports[0]}` : `ports ${ports.join(", ")}`;
        lines.push(`Connects to any server (${suffix})`);
      }
    } else {
      const prefixes = Array.from(
        new Set(
          (Array.isArray(caps.tcp.dnsSrvPrefixes) ? caps.tcp.dnsSrvPrefixes : [])
            .filter((prefix): prefix is string => typeof prefix === "string" && prefix.trim().length > 0)
            .map(prefix => prefix.trim()),
        ),
      );
      if (prefixes.length > 0) {
        lines.push(`Looks up DNS SRV records (${prefixes.join(", ")})`);
      }
    }
  }
  if (caps.deviceCamera === true) {
    lines.push("Use this machine's camera");
  }
  if (Array.isArray(caps.connections) && caps.connections.length > 0) {
    const names = caps.connections
      .map(c => c.generator?.split(".").pop() ?? "external account")
      .map(name => name.charAt(0).toUpperCase() + name.slice(1));
    lines.push(`Connected account actions (${Array.from(new Set(names)).join(", ")})`);
  }
  if (caps.workspace?.credential) {
    lines.push(`Workspace access (${caps.workspace.credential})`);
  }
  if (caps.eventRouting?.incoming?.length) {
    lines.push(`Incoming event routing (${caps.eventRouting.incoming.length} event types)`);
  }
  if (Array.isArray(caps.clipboard) && caps.clipboard.length > 0) {
    lines.push("Clipboard access");
  }
  if (Array.isArray(caps.agents) && caps.agents.length > 0) {
    lines.push("Interact with Room agents");
  }
  if (Array.isArray(caps.workflows) && caps.workflows.length > 0) {
    lines.push("Run workflows");
  }
  return lines;
}

/** Chariox shows an App to an agent with these; they are no actions (VIEW_TOOLS in app-package). */
const VIEW_TOOLS = new Set(["view_account", "view_actions", "view_changes", "view_state"]);

const LABEL_WORDS: Record<string, string> = {
  private: "shows private things",
  reaches_people: "someone else receives or sees it",
  spends: "costs money",
  permanent: "cannot be undone",
  security: "changes accounts, access or secrets",
};

function reachesInternet(caps: NonNullable<ParsedManifest["capabilities"]>): boolean {
  return Boolean(caps.network?.length || caps.tcp || caps.connections?.length || caps.workspace?.credential);
}

function hasAgentActions(manifest: ParsedManifest, files: Map<string, Buffer>): boolean {
  const read = (file?: string) =>
    (file ? JSON.parse(files.get(file)?.toString("utf8") ?? "{}") : {}) as { tools?: Array<{ name: string }>; uiActions?: unknown[] };
  const { uiActions = [] } = read(manifest.uiActions);
  const { tools = [] } = read(manifest.tools);
  return uiActions.length > 0 || tools.some(tool => !VIEW_TOOLS.has(tool.name));
}

/**
 * An App that can send something out must say what each action does, and whoever signs the catalog confirms it:
 * no program can see whether "Change" leaves out that someone else receives it. The questions stand in the
 * signing request, and the build returns them, because a build that signs at once writes no request.
 */
export function reviewQuestions(manifest: ParsedManifest, files: Map<string, Buffer>): string[] {
  if (!reachesInternet(manifest.capabilities ?? {}) || !hasAgentActions(manifest, files)) return [];
  const groups = manifest.agentActions ?? [];
  if (groups.length === 0) {
    throw new Error(
      `${manifest.appId} ${manifest.version} can reach the internet but does not say what its actions do. ` +
        'Add "agentActions" to app.json: put each action into a group with a name, "does": "read" or "change", and its labels, ' +
        'for example "reaches_people" when someone else receives it. Then build the package again.',
    );
  }
  return groups.map(group => {
    const labels = (group.labels ?? []).map(label => LABEL_WORDS[label] ?? label);
    const says = [group.does === "read" ? "only reads" : "changes something", ...labels].join("; ");
    const names = group.actions.map(action => `\`${action}\``).join(", ");
    return `"${group.name}" (${names}) says: ${says}. Is this all it does?`;
  });
}

export interface BuildCatalogOptions {
  packagesDir: string;
  outDir: string;
  metadataFile?: string | undefined;
  appPackageBin?: string | undefined;
  trustFile?: string | undefined;
  packageTrustFile?: string | undefined;
  keyFile?: string | undefined;
  unsignedForMacSign?: boolean | undefined;
  publisher?: StorePublisher | undefined;
  kernelProtocol?: number | undefined;
  nowMs?: number | undefined;
  ttlMs?: number | undefined;
}

export interface BuildCatalogResult {
  catalog: StoreCatalogV1;
  catalogPath: string;
  signaturePath: string | null;
  signRequestPath: string | null;
  sha256SumsPath: string | null;
  questions: string[];
  appCount: number;
}

export function buildStoreCatalog(options: BuildCatalogOptions): BuildCatalogResult {
  const nowMs = options.nowMs ?? Date.now();
  const ttlMs = options.ttlMs ?? DEFAULT_CATALOG_TTL_MS;
  const kernelProtocol = options.kernelProtocol ?? 1040;

  let publisher = options.publisher;
  let trustPublicKeyBase64: string | null = null;
  if (options.trustFile) {
    const trustDoc = JSON.parse(readFileSync(options.trustFile, "utf8")) as {
      publicKey?: string;
      public_key_base64?: string;
      publisher?: { id: string; name?: string; keyId: string };
      publisher_id?: string;
      key_id?: string;
    };
    if (trustDoc.publisher) {
      publisher = {
        id: trustDoc.publisher.id,
        name: trustDoc.publisher.name ?? trustDoc.publisher.id,
        key_id: trustDoc.publisher.keyId,
      };
      trustPublicKeyBase64 = trustDoc.publicKey ?? null;
    } else if (trustDoc.publisher_id && trustDoc.key_id) {
      publisher = {
        id: trustDoc.publisher_id,
        name: options.publisher?.name ?? "Chariox",
        key_id: trustDoc.key_id,
      };
      trustPublicKeyBase64 = trustDoc.public_key_base64 ?? null;
    }
  }
  if (!publisher) {
    throw new Error("publisher metadata is required (provide --trust or --publisher-id/--key-id)");
  }
  if (!options.unsignedForMacSign && !options.keyFile) {
    throw new Error("provide --key <ed25519-key> to sign, or --unsigned-for-mac-sign to stage for Mac signing");
  }

  const overrides: Record<string, StoreMetadataOverride> = { ...DEFAULT_APP_METADATA };
  if (options.metadataFile) {
    const custom = JSON.parse(readFileSync(options.metadataFile, "utf8")) as Record<string, StoreMetadataOverride>;
    for (const [appId, meta] of Object.entries(custom)) {
      overrides[appId] = { ...(overrides[appId] ?? {}), ...meta };
    }
  }

  const archiveFiles = readdirSync(options.packagesDir)
    .filter(name => name.endsWith(".chariox-app"))
    .sort()
    .map(name => path.join(options.packagesDir, name));
  if (archiveFiles.length === 0) {
    throw new Error(`no .chariox-app archives found in ${options.packagesDir}`);
  }

  const v1Dir = path.join(options.outDir, "v1");
  const packagesOut = path.join(v1Dir, "packages");
  const iconsOut = path.join(v1Dir, "icons");
  mkdirSync(packagesOut, { recursive: true });
  mkdirSync(iconsOut, { recursive: true });

  const entries: StoreCatalogEntry[] = [];
  const questionLines: string[] = [];
  const allQuestions: string[] = [];
  const checksumLines: string[] = [];

  for (const archivePath of archiveFiles) {
    if (options.appPackageBin) {
      const args = ["validate", archivePath, "--kernel-protocol", String(kernelProtocol)];
      const pkgTrust = options.packageTrustFile ?? options.trustFile;
      if (pkgTrust) {
        const trustRaw = JSON.parse(readFileSync(pkgTrust, "utf8")) as { schema?: string };
        if (trustRaw.schema === "chariox.developer-publisher.v1") {
          args.push("--trust", pkgTrust);
        }
      }
      execFileSync(options.appPackageBin, args, { stdio: "pipe" });
    }

    const archiveBytes = readFileSync(archivePath);
    const archiveDigestHex = sha256Hex(archiveBytes);
    const tarEntries = extractTarEntries(archiveBytes);
    const manifestRaw = tarEntries.get("manifest.json");
    if (!manifestRaw) {
      throw new Error(`archive ${archivePath} is missing manifest.json`);
    }
    const manifest = JSON.parse(manifestRaw.toString("utf8")) as ParsedManifest;
    if (!manifest.appId || !isSafePathSegment(manifest.appId)) {
      throw new Error(`invalid appId in ${archivePath}: ${String(manifest.appId)}`);
    }
    if (!manifest.version || !isSafePathSegment(manifest.version)) {
      throw new Error(`invalid version in ${archivePath}: ${String(manifest.version)}`);
    }
    const runtimeEngine = manifest.runtime?.engine;
    if (runtimeEngine !== "wasm" && runtimeEngine !== "node") {
      throw new Error(`unsupported runtime engine in ${archivePath}: ${String(runtimeEngine)}`);
    }
    if (!manifest.publisher?.id || !manifest.publisher?.keyId) {
      throw new Error(`archive ${archivePath} is missing publisher metadata`);
    }

    const questions = reviewQuestions(manifest, tarEntries);
    if (questions.length > 0) {
      allQuestions.push(...questions.map(question => `${manifest.appId} ${manifest.version}: ${question}`));
      questionLines.push("", `### \`${manifest.appId}\` v${manifest.version}`, ...questions.map(question => `- [ ] ${question}`));
    }

    const pkgRelPath = `v1/packages/${manifest.appId}/${manifest.version}/${archiveDigestHex}.chariox-app`;
    const pkgDest = path.join(options.outDir, pkgRelPath);
    mkdirSync(path.dirname(pkgDest), { recursive: true });
    cpSync(archivePath, pkgDest);
    checksumLines.push(`${archiveDigestHex}  ${pkgRelPath}`);

    let iconUrl: string | null = null;
    let iconSha256: string | null = null;
    let iconDataUrl: string | null = null;
    const iconEntryName = manifest.icon?.replace(/^\.\//, "");
    if (iconEntryName) {
      const iconBytes = tarEntries.get(iconEntryName);
      if (!iconBytes) {
        throw new Error(`archive ${archivePath} declares icon ${iconEntryName} but it is missing from the archive`);
      }
      iconDataUrl = validateSvgIcon(iconBytes);
      const iconDigestHex = sha256Hex(iconBytes);
      const iconRelPath = `v1/icons/${iconDigestHex}.svg`;
      writeFileSync(path.join(options.outDir, iconRelPath), iconBytes);
      iconUrl = `/${iconRelPath}`;
      iconSha256 = `sha256:${iconDigestHex}`;
      checksumLines.push(`${iconDigestHex}  ${iconRelPath}`);
    }

    const meta = overrides[manifest.appId] ?? {};
    const displayName = meta.display_name ?? manifest.displayName ?? manifest.appId;
    const summary = meta.summary ?? `${displayName} App for Chariox`;
    const description = meta.description ?? summary;
    const category = meta.category ?? "Productivity";

    entries.push({
      app_id: manifest.appId,
      display_name: displayName,
      summary,
      description,
      category,
      version: manifest.version,
      publisher: {
        id: manifest.publisher.id,
        name: manifest.publisher.name ?? publisher.name,
        key_id: manifest.publisher.keyId,
      },
      min_kernel_protocol: meta.min_kernel_protocol ?? kernelProtocol,
      required_features: Array.isArray(manifest.requiredFeatures) ? [...manifest.requiredFeatures] : [],
      runtime_engine: runtimeEngine,
      package_url: `/${pkgRelPath}`,
      package_sha256: `sha256:${archiveDigestHex}`,
      package_bytes: statSync(archivePath).size,
      icon_url: iconUrl,
      icon_sha256: iconSha256,
      icon_data_url: iconDataUrl,
      access_summary: summarizeManifestAccess(manifest),
    });
  }

  entries.sort((a, b) => a.display_name.localeCompare(b.display_name) || a.app_id.localeCompare(b.app_id));

  const catalog: StoreCatalogV1 = {
    schema: STORE_CATALOG_SCHEMA,
    generated_at_ms: nowMs,
    expires_at_ms: nowMs + ttlMs,
    publisher,
    apps: entries,
  };

  const canonicalBytes = Buffer.from(canonicalJson(catalog), "utf8");
  const catalogPath = path.join(v1Dir, "catalog.json");
  writeFileSync(catalogPath, canonicalBytes);
  const catalogDigestHex = sha256Hex(canonicalBytes);
  checksumLines.unshift(`${catalogDigestHex}  v1/catalog.json`);

  let signaturePath: string | null = null;
  let signRequestPath: string | null = null;
  let sha256SumsPath: string | null = null;

  if (options.unsignedForMacSign) {
    sha256SumsPath = path.join(options.outDir, "SHA256SUMS");
    writeFileSync(sha256SumsPath, `${checksumLines.join("\n")}\n`);
    signRequestPath = path.join(options.outDir, "SIGN_REQUEST.md");
    const appLines = entries.map(
      app => `- \`${app.app_id}\` (${app.display_name} v${app.version}) — \`${app.package_sha256}\``,
    );
    writeFileSync(
      signRequestPath,
      [
        "# Chariox Store Production Signing Request",
        "",
        `Catalog SHA-256: \`sha256:${catalogDigestHex}\``,
        `Publisher: \`${publisher.id}\` · key \`${publisher.key_id}\``,
        `Expires: \`${new Date(catalog.expires_at_ms).toISOString()}\``,
        "",
        "## Apps",
        ...appLines,
        "",
        ...(questionLines.length > 0
          ? ["## Questions before signing", "These Apps can reach the internet. Answer each question with yes, or send the App back.", ...questionLines, ""]
          : []),
        "## Mac Signing Steps",
        "1. Verify `shasum -a 256 -c SHA256SUMS`.",
        "2. Sign `v1/catalog.json` with the Chariox production Ed25519 signing key on the Mac and write the base64 signature to `v1/catalog.sig`.",
        "3. Publish `v1/` to the Store host (`apps/store` or static CDN). Keep the private key on the Mac only.",
        "",
      ].join("\n"),
    );
  } else {
    const privateKey = loadEd25519PrivateKey(readFileSync(options.keyFile!));
    const sigBase64 = signEd25519Base64(canonicalBytes, privateKey);
    if (trustPublicKeyBase64) {
      const pubKey = loadEd25519PublicKeyFromBase64(trustPublicKeyBase64);
      if (!verifyEd25519Base64(canonicalBytes, sigBase64, pubKey)) {
        throw new Error("generated catalog signature did not verify against --trust public key");
      }
    }
    signaturePath = path.join(v1Dir, "catalog.sig");
    writeFileSync(signaturePath, `${sigBase64}\n`);
  }

  return {
    catalog,
    catalogPath,
    signaturePath,
    signRequestPath,
    sha256SumsPath,
    questions: allQuestions,
    appCount: entries.length,
  };
}

export function verifyStoreCatalog(
  catalogBytes: Buffer,
  signatureBase64: string,
  trustedKeys: StoreTrustedKey[],
  nowMs: number = Date.now(),
): StoreCatalogV1 {
  const parsed = JSON.parse(catalogBytes.toString("utf8")) as StoreCatalogV1;
  if (parsed.schema !== STORE_CATALOG_SCHEMA) {
    throw new Error(`unexpected store catalog schema: ${String(parsed.schema)}`);
  }
  if (!Number.isFinite(parsed.expires_at_ms) || parsed.expires_at_ms <= nowMs) {
    throw new Error("store catalog has expired");
  }
  const canonical = Buffer.from(canonicalJson(parsed), "utf8");
  if (!canonical.equals(catalogBytes)) {
    throw new Error("store catalog bytes are not canonical JSON");
  }
  const matching = trustedKeys.filter(
    key => key.publisher_id === parsed.publisher?.id && key.key_id === parsed.publisher?.key_id,
  );
  if (matching.length === 0) {
    throw new Error(
      `untrusted store catalog publisher ${parsed.publisher?.id ?? "<none>"} / ${parsed.publisher?.key_id ?? "<none>"}`,
    );
  }
  const verified = matching.some(key =>
    verifyEd25519Base64(catalogBytes, signatureBase64, loadEd25519PublicKeyFromBase64(key.public_key_base64)),
  );
  if (!verified) {
    throw new Error("store catalog signature verification failed");
  }
  return parsed;
}

export function hasSignedCatalog(rootDir: string): boolean {
  return existsSync(path.join(rootDir, "v1/catalog.json")) && existsSync(path.join(rootDir, "v1/catalog.sig"));
}
