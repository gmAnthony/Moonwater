#!/usr/bin/env bash
# Runs one Rust CI check over every crate in the repository.
#
# If a root Cargo.toml exists (a workspace), the check runs once with
# --workspace, plus once for each crate outside it that has its own
# Cargo.lock. Without a workspace it runs once per tracked */Cargo.toml.
#
# Usage: scripts/ci/rust.sh fmt|clippy|test|wasm
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

check="${1:?usage: $0 fmt|clippy|test|wasm}"

# Workspace manifests get --workspace. A crate outside the workspace keeps its
# own Cargo.lock (calibration/ does), so it is checked on its own as well.
manifests=()
scopes=()
if [[ -f Cargo.toml ]]; then
  manifests+=(Cargo.toml)
  scopes+=(--workspace)
fi
while IFS= read -r manifest; do
  dir="$(dirname "$manifest")"
  if [[ ! -f Cargo.toml || -f "$dir/Cargo.lock" ]]; then
    manifests+=("$manifest")
    scopes+=("")
  fi
done < <(git ls-files '*Cargo.toml' | grep -v '^Cargo.toml$' | sort)

if [[ ${#manifests[@]} -eq 0 ]]; then
  echo "no Cargo.toml found" >&2
  exit 1
fi

for i in "${!manifests[@]}"; do
  manifest="${manifests[$i]}"
  scope=(${scopes[$i]})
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
      cargo_home="${CARGO_HOME:-$HOME/.cargo}"
      repo_root="$PWD"
      RUSTFLAGS="--remap-path-prefix=${cargo_home}=/cargo --remap-path-prefix=${repo_root}=/moonwater${RUSTFLAGS:+ ${RUSTFLAGS}}" \
        cargo build --manifest-path "$manifest" "${scope[@]}" --locked --release --config 'profile.release.opt-level="z"' --target wasm32-unknown-unknown
      ;;
    *)
      echo "unknown check: $check" >&2
      exit 2
      ;;
  esac
  echo "::endgroup::"
done
