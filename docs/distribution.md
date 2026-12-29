# Project Moonwater Distribution & Air-Gapped Offline Deployment

This guide covers how Project Moonwater artifacts are packaged, verified, and
deployed across workstations, CI pipelines, and air-gapped or bandwidth-limited
laboratories.

> **Status & Validation Notice (Constitution Article 2):** As of `v1.7.0`
> ([ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md),
> [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md),
> [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md),
> [ADR-0019](decisions/0019-clinical-and-cohort-plumbing-primitives.md),
> [ADR-0020](decisions/0020-streaming-memory-hardening-and-opfs-sinks.md),
> [ADR-0021](decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md),
> [ADR-0022](decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md),
> [ADR-0023](decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md),
> [ADR-0024](decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md),
> [ADR-0026](decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md)),
> Project Moonwater ships **44 microtools** (**42 `released` frozen at `1.0.0`**
> + **2 `experimental` at `0.1.0`**: `moonwater.bam-cat`, `moonwater.bam-index`)
> and **17 curated recipes** (**16 `released` at `1.0.0`** +
> `bam-cat-and-index@0.1.0`; zero clinical weights shipped with
> `moonwater.mlp-infer@1.0.0`). Every shipped tool and recipe retains
> `scientificValidation: "not-provided"`. Checksums verify content integrity
> against corruption or unexpected changes; they do not establish clinical
> validation or substitute for independent publisher authentication
> (Constitution Article 4).

## 0. Canonical Public Distribution Channels

- **Public GitHub Repository:** [github.com/gmAnthony/Moonwater](https://github.com/gmAnthony/Moonwater)
- **GitHub Releases (4-target CLI archives, LMIC Offline Bundles, `install.sh` / `install.ps1`, `moonwater.rb`, `SHA256SUMS.txt`):** [github.com/gmAnthony/Moonwater/releases](https://github.com/gmAnthony/Moonwater/releases)
- **Composite GitHub Action (zero third-party actions):** `uses: gmAnthony/Moonwater@v1.7.0` ([`action.yml`](../action.yml))
- **Homebrew Tap:** `brew install gmAnthony/tap/moonwater` (multi-arch macOS arm64 + Linux arm64/x86_64)
- **JS/TS WebAssembly SDK (`@moonwater/wasm`, 0 runtime deps):** [npmjs.com/package/@moonwater/wasm](https://www.npmjs.com/package/@moonwater/wasm) (`npm install @moonwater/wasm`)
- **Typed Python SDK (`moonwater`, 0 runtime deps):** [pypi.org/project/moonwater](https://pypi.org/project/moonwater/) (`pip install moonwater`)

## 1. 1-Command Checksum-Verifying Installers & Prebuilt Archives

### Quickstart: 1-Command Install (`install.sh` / `install.ps1`)

Both installers are zero-telemetry, verify the archive's SHA-256 digest against
`SHA256SUMS.txt` **before** extracting, refuse to proceed on mismatch, and run
`moonwater list` as a post-install smoke check:

```bash
# Linux (x86_64 / arm64) and macOS (Apple Silicon)
curl -fsSL https://github.com/gmAnthony/Moonwater/releases/latest/download/install.sh | bash

# Pin a specific version or install directory
curl -fsSL https://github.com/gmAnthony/Moonwater/releases/latest/download/install.sh | \
  bash -s -- --version 1.7.0 --install-dir "$HOME/.local/bin"

# Air-gapped mirror or local file:// directory (requires explicit --version)
./install.sh --version 1.7.0 --base-url "file:///path/to/release-assets" --install-dir "$HOME/.local/bin"
```

```powershell
# Windows (x86_64)
irm https://github.com/gmAnthony/Moonwater/releases/latest/download/install.ps1 | iex

# Pin a specific version, install directory, or air-gapped mirror
.\install.ps1 -Version 1.7.0 -InstallDir "$HOME\.moonwater\bin"
.\install.ps1 -Version 1.7.0 -BaseUrl "file:///C:/path/to/release-assets" -InstallDir "$HOME\.moonwater\bin"
```

### GitHub Actions (Composite Action, Zero Third-Party Actions)

Use the repository root [`action.yml`](../action.yml) in CI workflows to install
Moonwater via `install.sh` / `install.ps1` with fail-closed `SHA256SUMS.txt`
verification, run `moonwater doctor --json`, validate recipes, verify ADR-0008
receipts, or run post-install commands:

```yaml
- uses: gmAnthony/Moonwater@v1.7.0
  with:
    version: "1.7.0"
    doctor: "true"
    check-recipe: recipes/fastq-qc-bundle.json
```

Inputs: `version` (default `"1.7.0"`, accepts `"latest"`, `"X.Y.Z"`, or
`"vX.Y.Z"`), `base-url`, `install-dir`, `doctor` (default `"true"`),
`check-recipe`, `verify-receipt`, and `run`. Outputs: `version`,
`binary-path`, and `doctor-json`. Verified in CI by `scripts/ci/test-action.py`.

### 4-Target Release Archive & LMIC Offline Bundle Matrix

[GitHub Releases](https://github.com/gmAnthony/Moonwater/releases) (`.github/workflows/release.yml`) build native `moonwater` CLI
archives and self-contained LMIC offline bundles with the pinned Rust toolchain
for all 4 targets:

| Target Triple | Runner OS | CLI Archive | LMIC Offline Bundle | Offline Verifier |
| --- | --- | --- | --- | --- |
| `x86_64-unknown-linux-gnu` | `ubuntu-24.04` | `moonwater-<VER>-x86_64-unknown-linux-gnu.tar.gz` | `moonwater-offline-<VER>-x86_64-unknown-linux-gnu.tar.gz` | `./verify-offline.sh` |
| `aarch64-unknown-linux-gnu` | `ubuntu-24.04-arm` | `moonwater-<VER>-aarch64-unknown-linux-gnu.tar.gz` | `moonwater-offline-<VER>-aarch64-unknown-linux-gnu.tar.gz` | `./verify-offline.sh` |
| `aarch64-apple-darwin` | `macos-15` | `moonwater-<VER>-aarch64-apple-darwin.tar.gz` | `moonwater-offline-<VER>-aarch64-apple-darwin.tar.gz` | `./verify-offline.sh` |
| `x86_64-pc-windows-msvc` | `windows-2022` | `moonwater-<VER>-x86_64-pc-windows-msvc.zip` | `moonwater-offline-<VER>-x86_64-pc-windows-msvc.zip` | `pwsh ./verify-offline.ps1` |

To verify and extract a downloaded archive manually:

```bash
# Linux
sha256sum --ignore-missing -c SHA256SUMS.txt
tar -xzf moonwater-<VERSION>-<TARGET>.tar.gz
./moonwater-<VERSION>-<TARGET>/moonwater list

# macOS
shasum -a 256 --ignore-missing -c SHA256SUMS.txt
tar -xzf moonwater-<VERSION>-<TARGET>.tar.gz
./moonwater-<VERSION>-<TARGET>/moonwater list
```

```powershell
# Windows
Get-FileHash -Algorithm SHA256 moonwater-<VERSION>-x86_64-pc-windows-msvc.zip
Expand-Archive -LiteralPath moonwater-<VERSION>-x86_64-pc-windows-msvc.zip -DestinationPath .
.\moonwater-<VERSION>-x86_64-pc-windows-msvc\moonwater.exe list
```

## 2. Homebrew Formula (`Formula/moonwater.rb`) & Tap Sync

Moonwater ships a deterministic Homebrew formula generator
(`scripts/packaging/render-homebrew.py`) that renders `Formula/moonwater.rb`
directly from release `SHA256SUMS.txt` digests for macOS Apple Silicon
(`aarch64-apple-darwin`), Linux arm64 (`aarch64-unknown-linux-gnu`), and Linux
x86_64 (`x86_64-unknown-linux-gnu`):

```bash
python3 scripts/packaging/render-homebrew.py \
  --version 1.7.0 \
  --checksums SHA256SUMS.txt \
  --require-linux-arm64 \
  --out Formula/moonwater.rb

# Verify no drift against release checksums
python3 scripts/packaging/render-homebrew.py \
  --version 1.7.0 \
  --checksums SHA256SUMS.txt \
  --require-linux-arm64 \
  --check Formula/moonwater.rb
```

Each GitHub Release attaches the rendered multi-arch `moonwater.rb` alongside
the archives, installers, and `SHA256SUMS.txt`. When the `HOMEBREW_TAP_TOKEN`
repository secret is configured, tagged `v*` releases automatically sync
`Formula/moonwater.rb` to `gmAnthony/homebrew-tap` (otherwise the release
workflow logs a skip notice without failing).

### Installation & Publication Notes

- **Homebrew tap install:**
  ```bash
  brew install gmAnthony/tap/moonwater
  brew test moonwater
  ```
- **Local formula install (from a checkout):**
  ```bash
  brew install --formula ./Formula/moonwater.rb
  brew test moonwater
  ```
- **Homebrew Core status:** Moonwater is **not yet submitted to
  `homebrew-core`**. Install via `gmAnthony/tap/moonwater`, from the rendered
  `moonwater.rb` attached to any public [GitHub Release](https://github.com/gmAnthony/Moonwater/releases),
  or from a checkout of [github.com/gmAnthony/Moonwater](https://github.com/gmAnthony/Moonwater).

## 3. Python SDK (`python/moonwater`) & JS/TS SDK (`@moonwater/wasm`)

The typed Python interface in `python/` is a Python 3.10+ package with
**zero runtime dependencies** (`dependencies = []` in `python/pyproject.toml`).
Platform wheels for all 4 release targets (`x86_64` and `aarch64` Linux built
as static zero-glibc musl binaries tagged `manylinux_2_28_*.musllinux_1_2_*`,
`macosx_11_0_arm64`, and `win_amd64`) bundle the matching prebuilt native
`moonwater` binary directly so `pip install moonwater` runs offline without a
separate CLI or Rust installation (verify locally with `Moonwater.doctor()`),
alongside the pure-Python fallback `sdist`.

### Published Packages (OIDC Trusted Publishing)

- **PyPI:** `pip install moonwater` ([pypi.org/project/moonwater](https://pypi.org/project/moonwater/), `Development Status :: 5 - Production/Stable`, published via `.github/workflows/publish-python.yml` using PyPI OIDC Trusted Publishing with zero static tokens).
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
research laboratories, each release packages a single self-contained archive per
target (`.tar.gz` on Linux/macOS, deterministic `.zip` on Windows):

```text
moonwater-offline-<VERSION>-<TARGET>.tar.gz   # Linux x86_64/arm64, macOS arm64
moonwater-offline-<VERSION>-<TARGET>.zip      # Windows x86_64
```

Transfer one archive via USB drive or low-bandwidth link to obtain the entire
local Moonwater environment with zero runtime network dependencies:

```text
moonwater-offline-<VERSION>-<TARGET>/
├── bin/moonwater(.exe)        # Native CLI binary (zero runtime deps)
├── web/                       # Built static offline moonwater.dev site
│   ├── index.html
│   ├── assets/                # Bundled JS/CSS/fonts (no external CDNs)
│   └── catalog/               # Sealed snapshot.json, documents.json, WASM & copyable Rust source
├── scripts/serve-offline.py   # Zero-dep Python 3.10+ loopback static server
├── verify-offline.sh          # POSIX checksum + CLI + receipt + catalog verification
├── verify-offline.ps1         # PowerShell checksum + CLI + receipt + catalog verification
├── BUNDLE_MANIFEST.json       # Deterministic bundle metadata (binary path, target, format)
├── README-OFFLINE.md          # Quick air-gapped usage guide
└── SHA256SUMS.txt             # Deterministic SHA-256 digests of bundle artifacts
```

### Step-by-Step Air-Gapped Workflow

1. **Verify the downloaded archive checksum** against the release
   `SHA256SUMS.txt` (before or after USB transfer):
   ```bash
   # Linux (use `shasum -a 256 --ignore-missing -c SHA256SUMS.txt` on macOS)
   sha256sum --ignore-missing -c SHA256SUMS.txt
   ```
   ```powershell
   # Windows
   Get-FileHash -Algorithm SHA256 moonwater-offline-<VERSION>-x86_64-pc-windows-msvc.zip
   ```
2. **Extract and run the offline integrity & smoke check:**
   ```bash
   tar -xzf moonwater-offline-<VERSION>-<TARGET>.tar.gz
   cd moonwater-offline-<VERSION>-<TARGET>
   ./verify-offline.sh
   ```
   ```powershell
   Expand-Archive -LiteralPath moonwater-offline-<VERSION>-x86_64-pc-windows-msvc.zip -DestinationPath .
   cd moonwater-offline-<VERSION>-x86_64-pc-windows-msvc
   pwsh ./verify-offline.ps1
   ```
   Both verifiers require no internet access. They check all internal
   `SHA256SUMS.txt` digests, run `list --json`, execute `moonwater.seq-stats`
   on an inline FASTA with `--receipt`, verify the provenance receipt
   round-trip offline via `verify-receipt`, and parse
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
  --version 1.7.0 \
  --target x86_64-unknown-linux-gnu \
  --binary target/release/moonwater \
  --web-dist web/dist \
  --out dist/moonwater-offline-1.7.0-x86_64-unknown-linux-gnu.tar.gz

# Windows deterministic .zip bundle (stages bin/moonwater.exe + verify-offline.ps1)
node scripts/build-offline-bundle.mjs \
  --version 1.7.0 \
  --target x86_64-pc-windows-msvc \
  --binary target/release/moonwater.exe \
  --web-dist web/dist \
  --out dist/moonwater-offline-1.7.0-x86_64-pc-windows-msvc.zip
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
gh attestation verify oci://ghcr.io/gmanthony/moonwater:1.7.0 --owner gmAnthony
gh attestation verify oci://ghcr.io/gmanthony/moonwater:1.7.0-workflow --owner gmAnthony
```

Drop-in starter modules emitting verified ADR-0008 provenance receipts live in
[`examples/workflows/`](../examples/workflows/README.md):

- **Nextflow (nf-core DSL2):** `examples/workflows/nextflow/`
- **Snakemake 8+:** `examples/workflows/snakemake/`
- **WDL 1.1:** `examples/workflows/wdl/`

