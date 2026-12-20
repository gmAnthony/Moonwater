import type { IncomingMessage, ServerResponse } from 'node:http'
import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import type { PreviewServer, ViteDevServer } from 'vite'
import { defineConfig } from 'vitest/config'

const contentSecurityPolicy = [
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
].join('; ')

// Catalog `.gz` files are raw binary bioinformatics fixtures (e.g. gzipped FASTA/BED
// inputs and expected outputs), not HTTP-precompressed static bundles. Vite's built-in
// sirv middleware otherwise attaches `Content-Encoding: gzip` to any `.gz` path, causing
// browsers to transparently gunzip the payload before SHA-256 verification.
function preserveRawCatalogGzipBytes(req: IncomingMessage, res: ServerResponse) {
  if (!req.url || !/\/catalog\/assets\/.+\.gz(?:\?|$)/i.test(req.url)) return
  const origWriteHead = res.writeHead.bind(res)
  res.writeHead = ((statusCode: number, ...args: unknown[]) => {
    res.removeHeader('Content-Encoding')
    for (const arg of args) {
      if (arg && typeof arg === 'object' && !Array.isArray(arg)) {
        const headers = arg as Record<string, unknown>
        for (const key of Object.keys(headers)) {
          if (key.toLowerCase() === 'content-encoding') {
            delete headers[key]
          }
        }
        headers['Content-Type'] = 'application/gzip'
      }
    }
    return (origWriteHead as (...params: unknown[]) => ServerResponse)(statusCode, ...args)
  }) as typeof res.writeHead
}

function setDevHeaders(server: ViteDevServer) {
  server.middlewares.use((req, res, next) => {
    preserveRawCatalogGzipBytes(req, res)
    next()
  })
}

function setPreviewHeaders(server: PreviewServer) {
  server.middlewares.use((req, res, next) => {
    res.setHeader('Content-Security-Policy', contentSecurityPolicy)
    res.setHeader('Referrer-Policy', 'no-referrer')
    res.setHeader('X-Content-Type-Options', 'nosniff')
    preserveRawCatalogGzipBytes(req, res)
    next()
  })
}

function normalizeBasePath(raw = '/'): string {
  const trimmed = raw.trim().replace(/^\/+|\/+$/g, '')
  return trimmed.length === 0 ? '/' : `/${trimmed}/`
}

// Playwright builds against the test catalog, which adds the labeled
// development fixtures (calibration module and friends) to the real tools.
// Every other build ships web/public, which holds only real tools.
const publicDir = process.env.MOONWATER_PUBLIC_DIR ?? 'public'
const base = normalizeBasePath(process.env.MOONWATER_BASE_PATH ?? '/')

export default defineConfig({
  base,
  publicDir,
  plugins: [
    react(),
    tailwindcss(),
    {
      name: 'catalog-preview-headers',
      configureServer: setDevHeaders,
      configurePreviewServer: setPreviewHeaders,
    },
  ],
  server: {
    fs: {
      allow: ['..'],
    },
  },
  preview: {
    host: '127.0.0.1',
    port: 4173,
    strictPort: true,
  },
  build: {
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            {
              name: 'react-vendor',
              test: /node_modules\/(?:react|react-dom|react-router|scheduler)\//,
              priority: 20,
            },
            {
              name: 'docs-decisions',
              test: /\/docs\/decisions\/.+\.md/,
              priority: 10,
            },
          ],
        },
      },
    },
  },
  test: {
    environment: 'node',
    include: ['src/**/*.test.ts'],
  },
})
