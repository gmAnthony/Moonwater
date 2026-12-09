# Project Moonwater Distribution & Air-Gapped Offline Deployment

This guide covers how Project Moonwater artifacts are packaged, verified, and
deployed across workstations, CI pipelines, and air-gapped or bandwidth-limited
laboratories.

> **Status & Validation Notice (Constitution Article 2):** All shipped
> Moonwater microtools are `experimental` with
> `scientificValidation: "not-provided"`. Checksums verify content integrity
> against corruption or unexpected changes; they do not establish clinical
> validation or substitute for independent publisher authentication
> (Constitution Article 4).

## 1. Prebuilt CLI Tarballs & `SHA256SUMS.txt` Verification

GitHub Releases (`.github/workflows/release.yml`) build native `moonwater` CLI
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
  --version 0.2.0 \
  --checksums SHA256SUMS.txt \
  --out Formula/moonwater.rb

# Verify no drift against release checksums
python3 scripts/packaging/render-homebrew.py \
  --version 0.2.0 \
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
  `homebrew-core`**. Installing via a GitHub tap (`brew tap gmAnthony/moonwater`
  or `brew install gmAnthony/Moonwater/moonwater`) requires the repository or
  dedicated tap repository and its GitHub Release tarballs to be publicly
  accessible.

## 3. Python SDK (`python/moonwater`)

The typed Python interface in `python/` is a pure-Python 3.10+ package with
**zero runtime dependencies** (`dependencies = []` in `python/pyproject.toml`),
delegating all scientific computation to the compiled `moonwater` CLI binary.

### Offline / Local Use (No PyPI Required)

Use directly from a repository checkout without installing packages:

```bash
export PYTHONPATH="$PWD/python"
export MOONWATER_BIN="$PWD/target/debug/moonwater"
```

Or install offline into an existing Python 3.10+ environment:

```bash
pip install --no-build-isolation --no-deps ./python
```

### PyPI Trusted Publishing Workflow

`.github/workflows/publish-python.yml` builds the source distribution (`.tar.gz`)
and pure-Python wheel (`-py3-none-any.whl`), verifies that the wheel contains
`py.typed` and zero `Requires-Dist` runtime dependencies, and publishes via
PyPI OIDC Trusted Publishing (`pypa/gh-action-pypi-publish`) on GitHub Release
publication. A manual `workflow_dispatch` runs the full build and validation
without requiring PyPI credentials.

- **PyPI publication status:** `moonwater` is **not yet published to PyPI**.
  Before the first automated PyPI release, a maintainer must register the
  Pending Trusted Publisher on PyPI for repository `gmAnthony/Moonwater`,
  workflow `publish-python.yml`, and GitHub environment `pypi` (and ensure the
  repository and package version are ready for public release).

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
  --version 0.2.0 \
  --target x86_64-unknown-linux-gnu \
  --binary target/release/moonwater \
  --web-dist web/dist \
  --out dist/moonwater-offline-0.2.0-x86_64-unknown-linux-gnu.tar.gz
```
