/**
 * Vite configuration for the Moonwater zero-upload LMIC oncology pre-flight portal.
 *
 * - Aliases `@moonwater/wasm` to the local monorepo build for offline dev.
 * - Serves `../../web/public/catalog` at `/catalog` so sealed `.wasm` modules and
 *   synthetic non-clinical demo fixtures load from same-origin with zero egress.
 * - Enforces a strict local-only Content-Security-Policy (Constitution Article 3).
 *
 * License: MIT OR Apache-2.0
 */

import { createReadStream, existsSync, statSync } from 'node:fs';
import { dirname, extname, normalize, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const rootDir = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(rootDir, '../..');
const catalogDir = resolve(repoRoot, 'web/public/catalog');
const wasmSdkEntry = resolve(repoRoot, 'packages/moonwater-wasm/dist/index.js');

const CONTENT_SECURITY_POLICY = [
  "default-src 'self'",
  "script-src 'self' 'wasm-unsafe-eval'",
  "style-src 'self'",
  "img-src 'self' data:",
  "font-src 'self'",
  "connect-src 'self'",
  "worker-src 'self'",
  "object-src 'none'",
  "base-uri 'self'",
  "frame-ancestors 'none'",
  "form-action 'none'",
].join('; ');

const MIME_BY_EXT = {
  '.wasm': 'application/wasm',
  '.json': 'application/json; charset=utf-8',
  '.bed': 'text/plain; charset=utf-8',
  '.vcf': 'text/plain; charset=utf-8',
  '.sizes': 'text/plain; charset=utf-8',
  '.tsv': 'text/tab-separated-values; charset=utf-8',
  '.bam': 'application/octet-stream',
  '.bai': 'application/octet-stream',
  '.csi': 'application/octet-stream',
  '.safetensors': 'application/octet-stream',
};

function serveCatalogMiddleware(req, res, next) {
  if (!req.url || !req.url.startsWith('/catalog/')) {
    next();
    return;
  }

  const rawPath = req.url.split('?')[0].slice('/catalog/'.length);
  const safeRel = normalize(decodeURIComponent(rawPath)).replace(/^(\.\.[/\\])+/, '');
  const fullPath = resolve(catalogDir, safeRel);
  if (!fullPath.startsWith(catalogDir) || !existsSync(fullPath) || !statSync(fullPath).isFile()) {
    res.statusCode = 404;
    res.end('Catalog asset not found. Run `node scripts/seal-catalog.mjs` from the Moonwater repo root first.');
    return;
  }

  const ext = extname(fullPath).toLowerCase();
  res.setHeader('Content-Type', MIME_BY_EXT[ext] ?? 'application/octet-stream');
  res.setHeader('X-Content-Type-Options', 'nosniff');
  res.setHeader('Referrer-Policy', 'no-referrer');
  createReadStream(fullPath).pipe(res);
}

function setSecurityHeadersMiddleware(_req, res, next) {
  res.setHeader('Content-Security-Policy', CONTENT_SECURITY_POLICY);
  res.setHeader('Referrer-Policy', 'no-referrer');
  res.setHeader('X-Content-Type-Options', 'nosniff');
  next();
}

export default {
  resolve: {
    alias: {
      '@moonwater/wasm': wasmSdkEntry,
    },
  },
  server: {
    host: '127.0.0.1',
    port: 5180,
    fs: {
      allow: [repoRoot],
    },
  },
  plugins: [
    {
      name: 'moonwater-oncology-local-catalog',
      configureServer(server) {
        server.middlewares.use(serveCatalogMiddleware);
      },
      configurePreviewServer(server) {
        server.middlewares.use(setSecurityHeadersMiddleware);
        server.middlewares.use(serveCatalogMiddleware);
      },
    },
  ],
};
