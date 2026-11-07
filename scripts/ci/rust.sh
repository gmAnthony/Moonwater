#!/usr/bin/env bash
# Runs one Rust CI check over every crate in the repository.
#
# If a root Cargo.toml exists (a workspace), the check runs once with
# --workspace. Otherwise it runs once per tracked */Cargo.toml, so a
# standalone crate and a later workspace both work without editing CI.
#
# Usage: scripts/ci/rust.sh fmt|clippy|test|wasm
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

check="${1:?usage: $0 fmt|clippy|test|wasm}"

if [[ -f Cargo.toml ]]; then
  manifests=(Cargo.toml)
  scope=(--workspace)
else
  mapfile -t manifests < <(git ls-files '*Cargo.toml' | grep -v '^Cargo.toml$' | sort)
  scope=()
fi

if [[ ${#manifests[@]} -eq 0 ]]; then
  echo "no Cargo.toml found" >&2
  exit 1
fi

for manifest in "${manifests[@]}"; do
  echo "::group::${check} ${manifest}"
  case "$check" in
    fmt)
      cargo fmt --manifest-path "$manifest" --all --check
      ;;
    clippy)
      cargo clippy --manifest-path "$manifest" "${scope[@]}" --locked --all-targets -- -D warnings
      ;;
    test)
      cargo test --manifest-path "$manifest" "${scope[@]}" --locked
      ;;
    wasm)
      cargo build --manifest-path "$manifest" "${scope[@]}" --locked --release --target wasm32-unknown-unknown
      ;;
    *)
      echo "unknown check: $check" >&2
      exit 2
      ;;
  esac
  echo "::endgroup::"
done
