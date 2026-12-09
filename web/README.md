# Moonwater Catalog (`web/`)

A searchable catalog of versioned Moonwater tool contracts, with an interactive
WebAssembly workbench. It is a discovery and inspection site for microtool
records, not a hosted analysis service and not a UI component Storybook. See
[`docs/catalog-specification.md`](../docs/catalog-specification.md) for the full
specification.

The current development snapshot is `dev-2026-12-08`. It contains the first two
experimental Moonwater microtools (`moonwater.seq-stats` 0.1.0 and
`moonwater.seq-filter` 0.1.0) plus the two-step recipe
`moonwater.filter-and-stats` 0.1.0. No tool in this snapshot is marked
`released`, and none are scientifically validated.

The UI is built from shadcn/ui-style components in `src/components/ui/`
(light mode only, white/gray palette, IBM Plex Sans + IBM Plex Mono). See
[ADR-0003](../docs/decisions/0003-catalog-ui-shadcn.md) for the dependencies.

## What actually runs

- [`crates/seq-stats`](../crates/seq-stats/README.md) and
  [`crates/seq-filter`](../crates/seq-filter/README.md) (compiled to
  `wasm32-unknown-unknown`) run through the reviewed `moonwater-abi-v1` adapter
  with zero host imports (`{}`) and dynamic linear memory allocation, and expose
  their copyable Rust source in the **Source** tab.
- [`calibration/`](../calibration/README.md) is a non-biological Rust crate
  compiled to `wasm32-unknown-unknown` running through `calibration-abi-v1` to
  exercise exact match, deliberate mismatch, unimplemented policy, input
  rejection, trap, cancel, and timeout paths. It appears only in the test
  catalog described below, not on the shipped site.

All modules load in a dedicated worker, verify SHA-256 and byte size before
execution, and can be canceled or timed out.

## Test catalog

`npm run seal` writes two catalogs: `web/public/catalog/` (shipped, real tools
only) and `web/e2e/fixture-public/catalog/` (real tools plus labeled development
fixtures). Playwright builds with `MOONWATER_PUBLIC_DIR=e2e/fixture-public` so
the browser tests can exercise paths no real tool has yet. Besides the
calibration module, the test catalog holds these labeled fixtures, which have
no runnable module:

- `fixture.plan-only` is planned. The page offers the contract, not a run or a download.
- `fixture.window-count` has illustrative evidence and a recorded example. Nothing executes it.
- `dev.byte-census` 0.0.1 is deprecated. Its note file is not offered for download because redistribution is unknown.
- `fixture.linear-notes` is a curated recipe. Composition compatibility is structural. There is no build service and no compiled pipeline.

## Commands

Run from the repository root (with Node 22 and Rust):

```bash
cargo build --release --target wasm32-unknown-unknown --manifest-path calibration/Cargo.toml
npm install --prefix web
npm run seal
npm test
npm run lint
npm run dev
npm run build
npm run test:e2e
```

`npm run dev` serves the Vite app. `npm run test:e2e` builds the static site and
runs Playwright against `vite preview` on `http://127.0.0.1:4173`, using the
Chrome channel. The preview process sends the Content Security Policy, including
`wasm-unsafe-eval` so Chrome can compile the WASM module (that token does not
allow JavaScript `eval`). The dev server does not send the policy because Vite's
client needs a websocket. A static host should apply `web/deploy-headers.txt`.

`npm run seal` rewrites `web/public/catalog/` and `web/e2e/fixture-public/`
from the release WASM files and fixture bytes. Do not hand-edit those
directories. Set `MOONWATER_SEAL_RUSTC` to record the compiler that built the
WASM bytes when they were built elsewhere.

You normally do not need to seal by hand. The **Seal catalog** workflow
(`.github/workflows/seal.yml`) runs on pull requests that touch `crates/`,
`recipes/`, `calibration/`, or the sealer: it builds the WASM with the pinned
Rust toolchain, seals, commits the result to the branch, and re-runs CI. It can
also be started for any branch from the Actions tab. CI's **Catalog is sealed**
step fails when the committed catalogs do not match a fresh seal.

## Deploying

`web/vercel.json` rewrites client routes such as `/tools` to `index.html` (so
refreshing a page works) and sends the headers in `deploy-headers.txt`. A unit
test keeps the two in sync.

### Deploying to GitHub Pages

`.github/workflows/pages.yml` builds and publishes the shipped `web/public`
catalog (without development fixtures) on pushes to `main` and manual
`workflow_dispatch` runs.

- **One-time repository setting:** In GitHub, open
  **Settings -> Pages -> Source** and select **GitHub Actions**.
- **Subpath and custom-domain support:** The workflow passes
  `MOONWATER_BASE_PATH="${{ steps.pages.outputs.base_path }}/"` from
  `actions/configure-pages`, so the build resolves assets, catalog JSON, WASM
  modules, Web Workers, and client routes under `/Moonwater/` for project Pages
  and under `/` if a custom domain is configured.
- **SPA deep links:** The workflow copies `web/dist/index.html` to
  `web/dist/404.html` (no inline scripts) and writes `web/dist/.nojekyll`.
- **Local subpath check:** Test a subpath build locally from the repository root:

```bash
MOONWATER_BASE_PATH=/Moonwater/ npm run build
MOONWATER_BASE_PATH=/Moonwater/ npm --prefix web run preview
```

## Tested browser

Google Chrome 156.0.8078.47, Linux, through Playwright's Chrome channel. Other
browsers are not claimed.

## Privacy

The site has no accounts, database, analytics, remote fonts, or upload control.
URLs store the tool, version, tab, example id, and catalog filters. They do not
store fixture bytes or parameter values. Run inputs and outputs are not written
to browser storage.
