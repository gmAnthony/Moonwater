# Moonwater Catalog

A searchable catalog of versioned tool contracts, with one interactive WebAssembly workbench. It is a discovery site for library records, not a hosted analysis service and not a component Storybook.

The development snapshot is `dev-2026-10-27`. Every record in it is a fixture. None of them are released Moonwater tools, and none are scientifically validated.

## What actually runs

`calibration/` is a small Rust crate compiled to `wasm32-unknown-unknown`. The site loads that module in a dedicated worker through the reviewed `calibration-abi-v1` adapter, checks SHA-256 and size before execution, and can cancel or time out the worker. The module reports byte length, a short hex prefix, an input rejection, a trap, or a long spin. It does not implement a biological transform.

These records are labeled fixtures and have no runnable module:

- `fixture.plan-only` is planned. The page offers the contract, not a run or a download.
- `fixture.window-count` has illustrative evidence and a recorded example. Nothing executes it.
- `dev.byte-census` 0.0.1 is deprecated. Its note file is not offered for download because redistribution is unknown.
- `fixture.linear-notes` is a curated recipe. Composition compatibility is structural. There is no build service and no compiled pipeline.

## Commands

From the repository root, with Node 22 and Rust:

```bash
cargo test --manifest-path calibration/Cargo.toml
cargo build --release --target wasm32-unknown-unknown --manifest-path calibration/Cargo.toml
npm install --prefix web
npm run seal
npm test
npm run lint
npm run dev
npm run build
npm run test:e2e
```

`npm run dev` serves the Vite app. `npm run test:e2e` builds the static site and runs Playwright against `vite preview` on `http://127.0.0.1:4173`, using the Chrome channel. The preview process sends the content security policy, including `wasm-unsafe-eval` so Chrome can compile the calibration module. That token does not allow JavaScript eval. The dev server does not send the policy, because Vite's client needs a websocket. A static host should apply `web/deploy-headers.txt`.

`npm run seal` rewrites `web/public/catalog/` from the release WASM file and the fixture bytes. Do not hand-edit that directory.

## Rust workspace

The repository root is a Cargo workspace for Moonwater's Rust crates. Its first member is [`crates/seqio`](crates/seqio/README.md), the shared FASTA/FASTQ reader and writer. `calibration/` is deliberately excluded so its lockfile, release profile, and module path stay as the seal script expects; its commands above are unchanged.

```bash
cargo test --workspace
cargo build --release --target wasm32-unknown-unknown -p moonwater-seqio
```

## Tested browser

Google Chrome 156.0.8078.47, Linux, through Playwright's Chrome channel. Other browsers are not claimed.

## Privacy

The site has no accounts, database, analytics, remote fonts, or upload control. URLs store the tool, version, tab, example id, and catalog filters. They do not store fixture bytes or parameter values. Run inputs and outputs are not written to browser storage.
