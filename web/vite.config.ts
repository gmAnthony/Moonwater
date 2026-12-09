import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import type { PreviewServer } from 'vite'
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

function setPreviewHeaders(server: PreviewServer) {
  server.middlewares.use((_req, res, next) => {
    res.setHeader('Content-Security-Policy', contentSecurityPolicy)
    res.setHeader('Referrer-Policy', 'no-referrer')
    res.setHeader('X-Content-Type-Options', 'nosniff')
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
  test: {
    environment: 'node',
    include: ['src/**/*.test.ts'],
  },
})
