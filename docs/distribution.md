# Project Moonwater Distribution & Air-Gapped Offline Deployment

This guide covers how Project Moonwater artifacts are packaged, verified, and
deployed across workstations, CI pipelines, and air-gapped or bandwidth-limited
laboratories.

> **Status & Validation Notice (Constitution Article 2):** As of `v1.2.0`
> ([ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md),
> [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md),
> [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md)),
> 32 Tier A microtools and 12 curated recipes remain frozen at `1.0.0` (`released`),
> while 6 `0.1.0` tools (`allele-concordance`, `bam-chimeric`, `bam-filter`,
> `bam-redact`, `mlp-infer`, `mod-pileup-merge`) and 4 curated recipes remain
> `experimental`. Every shipped tool and recipe retains
> `scientificValidation: "not-provided"`. Checksums verify content integrity
> against corruption or unexpected changes; they do not establish clinical
> validation or substitute for independent publisher authentication
> (Constitution Article 4).

## 0. Canonical Public Distribution Channels

- **Public GitHub Repository:** [github.com/gmAnthony/Moonwater](https://github.com/gmAnthony/Moonwater)
- **GitHub Releases (Prebuilt CLI, LMIC Offline Bundles, `moonwater.rb`, `SHA256SUMS.txt`):** [github.com/gmAnthony/Moonwater/releases](https://github.com/gmAnthony/Moonwater/releases)
- **JS/TS WebAssembly SDK (`@moonwater/wasm`, 0 runtime deps):** [npmjs.com/package/@moonwater/wasm](https://www.npmjs.com/package/@moonwater/wasm) (`npm install @moonwater/wasm`)
- **Typed Python SDK (`moonwater`, 0 runtime deps):** [pypi.org/project/moonwater](https://pypi.org/project/moonwater/) (`pip install moonwater`)

## 1. Prebuilt CLI Tarballs & `SHA256SUMS.txt` Verification

[GitHub Releases](https://github.com/gmAnthony/Moonwater/releases) (`.github/workflows/release.yml`) build native `moonwater` CLI
archives with the pinned Rust toolchain for:

- `x86_64-unknown-linux-gnu` (Linux x86_64)
- `aarch64-apple-darwin` (macOS Apple Silicon)

Download the archive for your platform together with `SHA256SUMS.txt` and
verify the SHA-256 digest before extracting:

```bash
# Linux
sha256sum --ignore-missing -c SHA256SUMS.txt

# macOS
shasum -a 256 --ignore-missing -c SHA256SUMS.txt
```

Extract and run a quick smoke check:

```bash
tar -xzf moonwater-<VERSION>-<TARGET>.tar.gz
./moonwater-<VERSION>-<TARGET>/moonwater list
```

## 2. Homebrew Formula (`Formula/moonwater.rb`)

Moonwater ships a deterministic Homebrew formula generator
(`scripts/packaging/render-homebrew.py`) that renders `Formula/moonwater.rb`
directly from release `SHA256SUMS.txt` digests for both macOS Apple Silicon
(`aarch64-apple-darwin`) and Linux x86_64 (`x86_64-unknown-linux-gnu`):

```bash
python3 scripts/packaging/render-homebrew.py \
  --version 1.2.0 \
  --checksums SHA256SUMS.txt \
  --out Formula/moonwater.rb

# Verify no drift against release checksums
python3 scripts/packaging/render-homebrew.py \
  --version 1.2.0 \
  --checksums SHA256SUMS.txt \
  --check Formula/moonwater.rb
```

Each GitHub Release also attaches the rendered `moonwater.rb` alongside the
tarballs and `SHA256SUMS.txt`.

### Installation & Publication Notes

- **Local formula install (from a checkout):**
  ```bash
  brew install --formula ./Formula/moonwater.rb
  brew test moonwater
  ```
- **Tap / Homebrew Core status:** Moonwater is **not yet submitted to
  `homebrew-core`**. You can install directly from the rendered `moonwater.rb`
  attached to any public [GitHub Release](https://github.com/gmAnthony/Moonwater/releases)
  or from a checkout of [github.com/gmAnthony/Moonwater](https://github.com/gmAnthony/Moonwater).

## 3. Python SDK (`python/moonwater`) & JS/TS SDK (`@moonwater/wasm`)

The typed Python interface in `python/` is a pure-Python 3.10+ package with
**zero runtime dependencies** (`dependencies = []` in `python/pyproject.toml`),
delegating all scientific computation to the compiled `moonwater` CLI binary.

### Published Packages (OIDC Trusted Publishing)

- **PyPI:** `pip install moonwater` ([pypi.org/project/moonwater](https://pypi.org/project/moonwater/), published via `.github/workflows/publish-python.yml` using PyPI OIDC Trusted Publishing with zero static tokens).
- **npm:** `npm install @moonwater/wasm` ([npmjs.com/package/@moonwater/wasm](https://www.npmjs.com/package/@moonwater/wasm), published via `.github/workflows/publish-npm.yml` using npm OIDC Trusted Publishing with `--provenance`).

### Offline / Local Use (No Registry Required)

Use directly from a repository checkout without installing packages:

```bash
export PYTHONPATH="$PWD/python"
export MOONWATER_BIN="$PWD/target/debug/moonwater"
```

Or install offline into an existing Python 3.10+ environment:

```bash
pip install --no-build-isolation --no-deps ./python
```

## 4. LMIC Air-Gapped Offline Deployment

For low-connectivity, bandwidth-constrained, or air-gapped clinical and
research laboratories, each release packages a single self-contained archive:

```text
moonwater-offline-<VERSION>-<TARGET>.tar.gz
```

Transfer one archive via USB drive or low-bandwidth link to obtain the entire
local Moonwater environment with zero runtime network dependencies:

```text
moonwater-offline-<VERSION>-<TARGET>/
├── bin/moonwater              # Native CLI binary (zero runtime deps)
├── web/                       # Built static offline moonwater.dev site
│   ├── index.html
│   ├── assets/                # Bundled JS/CSS/fonts (no external CDNs)
│   └── catalog/               # Sealed snapshot.json, documents.json, WASM & copyable Rust source
├── scripts/serve-offline.py   # Zero-dep Python 3.10+ loopback static server
├── verify-offline.sh          # Offline checksum + CLI + receipt + catalog verification
├── README-OFFLINE.md          # Quick air-gapped usage guide
└── SHA256SUMS.txt             # Deterministic SHA-256 digests of bundle artifacts
```

### Step-by-Step Air-Gapped Workflow

1. **Verify the downloaded archive checksum** against the release
   `SHA256SUMS.txt` (before or after USB transfer):
   ```bash
   sha256sum --ignore-missing -c SHA256SUMS.txt
   ```
2. **Extract and run the offline integrity & smoke check:**
   ```bash
   tar -xzf moonwater-offline-<VERSION>-<TARGET>.tar.gz
   cd moonwater-offline-<VERSION>-<TARGET>
   ./verify-offline.sh
   ```
   `verify-offline.sh` requires no internet access. It checks all internal
   `SHA256SUMS.txt` digests, runs `./bin/moonwater list --json`, executes
   `moonwater.seq-stats` on an inline FASTA with `--receipt`, verifies the
   provenance receipt round-trip offline via `verify-receipt`, and parses
   `web/catalog/snapshot.json`.
3. **Run CLI microtools and recipes completely offline:**
   ```bash
   ./bin/moonwater list
   ./bin/moonwater run moonwater.seq-stats \
     --config '{"format":"fasta"}' \
     --input reads.fa \
     --receipt reads.receipt.json
   ```
4. **Launch the local zero-upload browser catalog & WASM workbench (optional):**
   ```bash
   python3 scripts/serve-offline.py --port 8080
   ```
   Open `http://127.0.0.1:8080/` in any local browser.
   - Binds strictly to `127.0.0.1` by default (Constitution Article 3).
   - Serves the exact `Content-Security-Policy`, `Referrer-Policy: no-referrer`,
     and `X-Content-Type-Options: nosniff` headers from `web/deploy-headers.txt`.
   - Sets `application/wasm` for `.wasm` modules and handles SPA client routes
     (`/tools/...`, `/recipes/...`, `/about/...`) while returning `404` for
     missing `/catalog/` or `/assets/` paths.
   - Makes zero outbound network requests and writes no telemetry or user data.

### Building an Offline Bundle Locally from Source

To assemble a custom offline bundle on a build machine with Rust and Node.js 22:

```bash
cargo build --release --locked -p moonwater-cli --bin moonwater
npm ci --ignore-scripts --no-audit --no-fund --prefix web
npm run build
node scripts/build-offline-bundle.mjs \
  --version 1.2.0 \
  --target x86_64-unknown-linux-gnu \
  --binary target/release/moonwater \
  --web-dist web/dist \
  --out dist/moonwater-offline-1.2.0-x86_64-unknown-linux-gnu.tar.gz
```

## 5. Signed OCI Containers (GHCR) & Workflow Engine Modules

GitHub Actions (`.github/workflows/publish-oci.yml`) builds and attests
multi-architecture (`linux/amd64` + `linux/arm64`) OCI images from the root
`Dockerfile` and publishes them to GitHub Container Registry
([`ghcr.io/gmanthony/moonwater`](https://github.com/gmAnthony/Moonwater/pkgs/container/moonwater))
with zero static registry keys:

- **`ghcr.io/gmanthony/moonwater:<VERSION>` (`FROM scratch`, default):**
  Statically linked musl binary (`0` dynamic C libraries, non-root UID `65532`,
  zero shell) for direct `docker run`, Kubernetes, and sandboxed AI-agent runs.
- **`ghcr.io/gmanthony/moonwater:<VERSION>-workflow` (`alpine:3.21` + `bash`):**
  Minimal workflow-engine image exposing `moonwater` on `$PATH` with `/bin/bash`
  and no `ENTRYPOINT` override so Nextflow, Snakemake, WDL (Cromwell / MiniWDL /
  Terra), and Apptainer/Singularity task wrappers execute cleanly.

Verify SLSA build-provenance attestations before running:

```bash
gh attestation verify oci://ghcr.io/gmanthony/moonwater:1.2.0 --owner gmAnthony
gh attestation verify oci://ghcr.io/gmanthony/moonwater:1.2.0-workflow --owner gmAnthony
```

Drop-in starter modules emitting verified ADR-0008 provenance receipts live in
[`examples/workflows/`](../examples/workflows/README.md):

- **Nextflow (nf-core DSL2):** `examples/workflows/nextflow/`
- **Snakemake 8+:** `examples/workflows/snakemake/`
- **WDL 1.1:** `examples/workflows/wdl/`

