import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { isSafePathSegment } from "./catalog.js";
import { sha256Hex } from "./crypto.js";

export interface StoreServerOptions {
  dataDir: string;
  host?: string;
  port?: number;
}

const SHA256_HEX_RE = /^[a-f0-9]{64}$/;

function resolveArtifactPath(dataDir: string, pathname: string): {
  filePath: string;
  contentType: string;
  cacheControl: string;
  extraHeaders?: Record<string, string>;
} | null {
  if (pathname === "/v1/catalog.json") {
    return {
      filePath: path.join(dataDir, "v1", "catalog.json"),
      contentType: "application/json; charset=utf-8",
      cacheControl: "public, max-age=60, must-revalidate",
    };
  }
  if (pathname === "/v1/catalog.sig") {
    return {
      filePath: path.join(dataDir, "v1", "catalog.sig"),
      contentType: "text/plain; charset=utf-8",
      cacheControl: "public, max-age=60, must-revalidate",
    };
  }

  const pkgMatch = /^\/v1\/packages\/([^/]+)\/([^/]+)\/([a-f0-9]{64})\.chariox-app$/.exec(pathname);
  if (pkgMatch) {
    const appId = pkgMatch[1];
    const version = pkgMatch[2];
    const digest = pkgMatch[3];
    if (!appId || !version || !digest || !isSafePathSegment(appId) || !isSafePathSegment(version) || !SHA256_HEX_RE.test(digest)) {
      return null;
    }
    return {
      filePath: path.join(dataDir, "v1", "packages", appId, version, `${digest}.chariox-app`),
      contentType: "application/octet-stream",
      cacheControl: "public, max-age=31536000, immutable",
    };
  }

  const iconMatch = /^\/v1\/icons\/([a-f0-9]{64})\.svg$/.exec(pathname);
  if (iconMatch) {
    const digest = iconMatch[1];
    if (!digest || !SHA256_HEX_RE.test(digest)) return null;
    return {
      filePath: path.join(dataDir, "v1", "icons", `${digest}.svg`),
      contentType: "image/svg+xml; charset=utf-8",
      cacheControl: "public, max-age=31536000, immutable",
      extraHeaders: {
        "Content-Security-Policy": "default-src 'none'; sandbox",
      },
    };
  }

  return null;
}

function sendJson(res: ServerResponse, status: number, body: unknown): void {
  const payload = Buffer.from(JSON.stringify(body), "utf8");
  res.writeHead(status, {
    "Content-Type": "application/json; charset=utf-8",
    "Content-Length": String(payload.length),
    "X-Content-Type-Options": "nosniff",
  });
  res.end(payload);
}

export function createStoreServer(options: StoreServerOptions): Server {
  const rootDir = path.resolve(options.dataDir);

  return createServer((req: IncomingMessage, res: ServerResponse) => {
    const method = req.method ?? "GET";
    if (method !== "GET" && method !== "HEAD") {
      res.setHeader("Allow", "GET, HEAD");
      sendJson(res, 405, { error: "method_not_allowed" });
      return;
    }

    let pathname: string;
    try {
      pathname = new URL(req.url ?? "/", "http://store.local").pathname;
    } catch {
      sendJson(res, 400, { error: "invalid_url" });
      return;
    }

    if (pathname === "/healthz") {
      const ready =
        existsSync(path.join(rootDir, "v1", "catalog.json")) &&
        existsSync(path.join(rootDir, "v1", "catalog.sig"));
      sendJson(res, ready ? 200 : 503, { ok: ready, service: "chariox-store" });
      return;
    }

    const artifact = resolveArtifactPath(rootDir, pathname);
    if (!artifact) {
      sendJson(res, 404, { error: "not_found" });
      return;
    }

    const resolved = path.resolve(artifact.filePath);
    if (!resolved.startsWith(`${rootDir}${path.sep}`) || !existsSync(resolved)) {
      sendJson(res, 404, { error: "not_found" });
      return;
    }

    const bytes = readFileSync(resolved);
    const etag = `"sha256-${sha256Hex(bytes)}"`;
    const headers: Record<string, string> = {
      "Content-Type": artifact.contentType,
      "Content-Length": String(bytes.length),
      "Cache-Control": artifact.cacheControl,
      ETag: etag,
      "X-Content-Type-Options": "nosniff",
      ...(artifact.extraHeaders ?? {}),
    };

    if (req.headers["if-none-match"] === etag) {
      res.writeHead(304, { ETag: etag, "Cache-Control": artifact.cacheControl, "X-Content-Type-Options": "nosniff" });
      res.end();
      return;
    }

    res.writeHead(200, headers);
    if (method === "HEAD") {
      res.end();
    } else {
      res.end(bytes);
    }
  });
}

export async function startStoreServer(options: StoreServerOptions): Promise<{
  server: Server;
  url: string;
  port: number;
  close: () => Promise<void>;
}> {
  const host = options.host ?? "127.0.0.1";
  const port = options.port ?? 0;
  const server = createStoreServer(options);

  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(port, host, () => {
      server.off("error", reject);
      resolve();
    });
  });

  const addr = server.address();
  if (!addr || typeof addr === "string") {
    throw new Error("failed to determine store server listen address");
  }
  return {
    server,
    port: addr.port,
    url: `http://${host}:${addr.port}`,
    close: () =>
      new Promise<void>((resolve, reject) => {
        server.close(err => (err ? reject(err) : resolve()));
      }),
  };
}
