#!/usr/bin/env node
import { buildStoreCatalog } from "./catalog.js";

function parseArgs(argv: string[]): Record<string, string | boolean> {
  const out: Record<string, string | boolean> = {};
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (!arg || !arg.startsWith("--")) continue;
    const key = arg.slice(2);
    const next = argv[i + 1];
    if (!next || next.startsWith("--")) {
      out[key] = true;
    } else {
      out[key] = next;
      i += 1;
    }
  }
  return out;
}

const [command, ...rest] = process.argv.slice(2);
if (command !== "build") {
  console.error(
    "usage: chariox-store-catalog build --packages <dir> --out <dir> [--key <ed25519> --trust <json> | --unsigned-for-mac-sign --publisher-id <id> --publisher-name <name> --key-id <id>] [--metadata <json>] [--app-package-bin <bin>] [--kernel-protocol <n>]",
  );
  process.exit(2);
}

const args = parseArgs(rest);
const packagesDir = String(args.packages ?? "");
const outDir = String(args.out ?? "");
if (!packagesDir || !outDir) {
  console.error("error: --packages and --out are required");
  process.exit(2);
}

const publisher =
  args["publisher-id"] && args["key-id"]
    ? {
        id: String(args["publisher-id"]),
        name: String(args["publisher-name"] ?? args["publisher-id"]),
        key_id: String(args["key-id"]),
      }
    : undefined;

const result = buildStoreCatalog({
  packagesDir,
  outDir,
  metadataFile: typeof args.metadata === "string" ? args.metadata : undefined,
  appPackageBin: typeof args["app-package-bin"] === "string" ? args["app-package-bin"] : undefined,
  trustFile: typeof args.trust === "string" ? args.trust : undefined,
  packageTrustFile: typeof args["package-trust"] === "string" ? args["package-trust"] : undefined,
  keyFile: typeof args.key === "string" ? args.key : undefined,
  unsignedForMacSign: Boolean(args["unsigned-for-mac-sign"]),
  publisher,
  kernelProtocol: typeof args["kernel-protocol"] === "string" ? Number(args["kernel-protocol"]) : undefined,
});

console.log(
  JSON.stringify(
    {
      appCount: result.appCount,
      catalogPath: result.catalogPath,
      signaturePath: result.signaturePath,
      signRequestPath: result.signRequestPath,
      sha256SumsPath: result.sha256SumsPath,
      questions: result.questions,
    },
    null,
    2,
  ),
);
