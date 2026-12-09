#!/usr/bin/env bash
# Offline integrity and smoke verification for a Moonwater air-gapped bundle.
# Zero network dependencies. Exits 0 on full pass, non-zero immediately on failure.

set -euo pipefail

BUNDLE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$BUNDLE_DIR"

if [[ ! -f "SHA256SUMS.txt" ]]; then
  echo "FAIL: SHA256SUMS.txt not found in $BUNDLE_DIR" >&2
  exit 1
fi

# 1. Verify SHA-256 checksums (Linux sha256sum or macOS shasum).
if command -v sha256sum >/dev/null 2>&1; then
  sha256sum -c SHA256SUMS.txt >/dev/null
elif command -v shasum >/dev/null 2>&1; then
  shasum -a 256 -c SHA256SUMS.txt >/dev/null
else
  echo "FAIL: neither sha256sum nor shasum found on PATH" >&2
  exit 1
fi
checksum_count="$(wc -l < SHA256SUMS.txt | tr -d ' ')"

# 2. Verify bundled CLI binary and provenance receipt round-trip.
if [[ ! -x "./bin/moonwater" ]]; then
  echo "FAIL: ./bin/moonwater is missing or not executable" >&2
  exit 1
fi

list_json="$(./bin/moonwater list --json)"
if [[ "$list_json" != *"moonwater.seq-stats"* ]]; then
  echo "FAIL: moonwater list --json did not include moonwater.seq-stats" >&2
  exit 1
fi

tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT

sample_fa="$tmp_dir/sample.fa"
stats_out="$tmp_dir/stats.json"
receipt_json="$tmp_dir/stats.receipt.json"

printf '>s1\nACGTACGT\n' > "$sample_fa"

./bin/moonwater run moonwater.seq-stats \
  --config '{"format":"fasta"}' \
  --input "$sample_fa" \
  --output "$stats_out" \
  --receipt "$receipt_json"

stats_text="$(cat "$stats_out")"
if [[ "$stats_text" != *'"recordCount":1'* || "$stats_text" != *'"totalBases":8'* ]]; then
  echo "FAIL: unexpected seq-stats output: $stats_text" >&2
  exit 1
fi

verify_json="$(./bin/moonwater verify-receipt "$receipt_json" \
  --input "$sample_fa" \
  --output "$stats_out" \
  --json)"
if [[ "$verify_json" != *'"verified":true'* ]]; then
  echo "FAIL: verify-receipt did not report verified=true: $verify_json" >&2
  exit 1
fi

# 3. Verify bundled offline catalog snapshot exists and parses cleanly.
snapshot_path="./web/catalog/snapshot.json"
if [[ ! -f "$snapshot_path" ]]; then
  echo "FAIL: $snapshot_path not found" >&2
  exit 1
fi

if command -v python3 >/dev/null 2>&1; then
  tool_count="$(python3 -c '
import json, sys
with open(sys.argv[1], encoding="utf-8") as fh:
    data = json.load(fh)
tools = data.get("tools")
if not isinstance(tools, list) or len(tools) == 0:
    sys.exit("catalog snapshot.json has no tools list")
print(len(tools))
' "$snapshot_path")"
elif command -v node >/dev/null 2>&1; then
  tool_count="$(node -e '
const fs = require("node:fs");
const data = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
if (!Array.isArray(data.tools) || data.tools.length === 0) {
  console.error("catalog snapshot.json has no tools list");
  process.exit(1);
}
console.log(data.tools.length);
' "$snapshot_path")"
else
  echo "FAIL: neither python3 nor node found to validate $snapshot_path" >&2
  exit 1
fi

echo "PASS: Moonwater offline bundle verified successfully."
echo "  - SHA-256 checksums verified: ${checksum_count} files"
echo "  - CLI smoke test: list --json, seq-stats, verify-receipt round-trip OK"
echo "  - Offline catalog snapshot: ${tool_count} tools parsed cleanly"
