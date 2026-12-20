#!/usr/bin/env bash
# Zero-telemetry, fail-closed SHA-256-verifying installer for the Moonwater CLI.
#
# Usage:
#   install.sh [--version <vX.Y.Z|X.Y.Z|latest>] [--install-dir <DIR>]
#              [--repo <OWNER/REPO>] [--base-url <URL_OR_FILE_URI>]
#              [--target <TRIPLE>] [--skip-smoke]
#
# Example:
#   curl -fsSL https://github.com/gmAnthony/Moonwater/releases/latest/download/install.sh | bash
#
# Zero external dependencies beyond POSIX/Bash coreutils, curl (for HTTP/HTTPS),
# tar, and sha256sum (or shasum).

set -euo pipefail

TMP_DIR=""

usage() {
  cat <<'EOF'
Usage: install.sh [OPTIONS]

Install the prebuilt Moonwater CLI after verifying its SHA-256 digest against
SHA256SUMS.txt before extracting.

Options:
  --version <VER>       Release version (e.g. 1.4.0, v1.4.0, or latest; default: latest)
  --install-dir <DIR>   Destination directory (default: ${MOONWATER_INSTALL_DIR:-$HOME/.local/bin})
  --repo <OWNER/REPO>   GitHub repository (default: gmAnthony/Moonwater)
  --base-url <URL>      Mirror base URL or file:// URI (requires explicit --version)
  --target <TRIPLE>     Target triple override (auto-detected if omitted)
  --skip-smoke          Skip post-install `moonwater list` check (for cross-arch tests)
  -h, --help            Show this help and exit
EOF
}

fail() {
  echo "error: $*" >&2
  exit 1
}

detect_target() {
  local os arch
  os="$(uname -s)"
  arch="$(uname -m)"
  case "${os}:${arch}" in
    Linux:x86_64 | Linux:amd64)
      echo "x86_64-unknown-linux-gnu"
      ;;
    Linux:aarch64 | Linux:arm64)
      echo "aarch64-unknown-linux-gnu"
      ;;
    Darwin:arm64 | Darwin:aarch64)
      echo "aarch64-apple-darwin"
      ;;
    *)
      fail "unsupported platform ${os}/${arch}. Supported targets: x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu, aarch64-apple-darwin (or install.ps1 for x86_64-pc-windows-msvc)."
      ;;
  esac
}

validate_target() {
  local target="$1"
  case "$target" in
    x86_64-unknown-linux-gnu | aarch64-unknown-linux-gnu | aarch64-apple-darwin)
      return 0
      ;;
    *windows*)
      fail "target '${target}' is a Windows target; use install.ps1 instead."
      ;;
    *)
      fail "unsupported target '${target}'. Supported POSIX targets: x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu, aarch64-apple-darwin."
      ;;
  esac
}

fetch_asset() {
  local base_url="$1"
  local filename="$2"
  local dest="$3"
  local allow_http="$4"
  local url="${base_url%/}/${filename}"

  if [[ "$base_url" == file://* ]]; then
    local local_dir="${base_url#file://}"
    local_dir="${local_dir%/}"
    local src="${local_dir}/${filename}"
    [[ -f "$src" ]] || fail "local release asset not found: ${src}"
    cp -- "$src" "$dest"
    return 0
  fi

  command -v curl >/dev/null 2>&1 || fail "curl is required to download ${url}"
  local proto="=https"
  if [[ "$allow_http" == "true" ]]; then
    proto="=https,http"
  fi
  curl --fail --show-error --silent --location --proto "$proto" --tlsv1.2 --output "$dest" "$url" \
    || fail "failed to download ${url}"
}

compute_sha256() {
  local file_path="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$file_path" | awk '{ print tolower($1) }'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$file_path" | awk '{ print tolower($1) }'
  else
    fail "neither sha256sum nor shasum found on PATH; cannot verify archive checksum."
  fi
}

lookup_checksum_for_exact_file() {
  local sums_file="$1"
  local target_name="$2"
  awk -v want="$target_name" '
    function trim(s) { sub(/^[[:space:]]+/, "", s); sub(/[[:space:]]+$/, "", s); return s }
    {
      line = trim($0)
      sub(/\r$/, "", line)
      if (line == "" || substr(line, 1, 1) == "#") next
      if (match(line, /^[0-9a-fA-F]+[[:space:]]+\*/)) {
        digest = $1
        name = substr(line, RLENGTH + 1)
      } else if (match(line, /^[0-9a-fA-F]+[[:space:]]+/)) {
        digest = $1
        name = substr(line, RLENGTH + 1)
      } else {
        next
      }
      name = trim(name)
      if (substr(name, 1, 2) == "./") name = substr(name, 3)
      if (name == want) {
        low = tolower(digest)
        if (length(low) != 64 || low !~ /^[0-9a-f]{64}$/) {
          print "ERR:invalid digest length for " want > "/dev/stderr"
          exit 2
        }
        if (found && prev != low) {
          print "ERR:conflicting digests for " want > "/dev/stderr"
          exit 2
        }
        found = 1
        prev = low
      }
    }
    END {
      if (!found) exit 3
      print prev
    }
  ' "$sums_file"
}

resolve_latest_for_target() {
  local sums_file="$1"
  local target="$2"
  awk -v tgt="$target" '
    function trim(s) { sub(/^[[:space:]]+/, "", s); sub(/[[:space:]]+$/, "", s); return s }
    {
      line = trim($0)
      sub(/\r$/, "", line)
      if (line == "" || substr(line, 1, 1) == "#") next
      if (!match(line, /^[0-9a-fA-F]+[[:space:]]+\*?/)) next
      digest = tolower($1)
      name = trim(substr(line, RLENGTH + 1))
      if (substr(name, 1, 2) == "./") name = substr(name, 3)
      pattern = "^moonwater-[0-9]+\\.[0-9]+\\.[0-9]+([.-][0-9A-Za-z.-]+)?-" tgt "\\.tar\\.gz$"
      if (name ~ pattern) {
        if (length(digest) != 64 || digest !~ /^[0-9a-f]{64}$/) {
          print "ERR:invalid digest for " name > "/dev/stderr"
          exit 2
        }
        if (found && (prev_name != name || prev_digest != digest)) {
          print "ERR:multiple matching archives for " tgt > "/dev/stderr"
          exit 2
        }
        found = 1
        prev_name = name
        prev_digest = digest
      }
    }
    END {
      if (!found) exit 3
      prefix = "moonwater-"
      suffix = "-" tgt ".tar.gz"
      ver = substr(prev_name, length(prefix) + 1, length(prev_name) - length(prefix) - length(suffix))
      print ver " " prev_name " " prev_digest
    }
  ' "$sums_file"
}

main() {
  local raw_version="latest"
  local install_dir="${MOONWATER_INSTALL_DIR:-$HOME/.local/bin}"
  local repo="gmAnthony/Moonwater"
  local base_url=""
  local target=""
  local skip_smoke="false"

  while [[ $# -gt 0 ]]; do
    case "$1" in
      --version)
        [[ $# -ge 2 ]] || fail "missing value for --version"
        raw_version="$2"
        shift 2
        ;;
      --version=*)
        raw_version="${1#*=}"
        shift
        ;;
      --install-dir)
        [[ $# -ge 2 ]] || fail "missing value for --install-dir"
        install_dir="$2"
        shift 2
        ;;
      --install-dir=*)
        install_dir="${1#*=}"
        shift
        ;;
      --repo)
        [[ $# -ge 2 ]] || fail "missing value for --repo"
        repo="$2"
        shift 2
        ;;
      --repo=*)
        repo="${1#*=}"
        shift
        ;;
      --base-url)
        [[ $# -ge 2 ]] || fail "missing value for --base-url"
        base_url="$2"
        shift 2
        ;;
      --base-url=*)
        base_url="${1#*=}"
        shift
        ;;
      --target)
        [[ $# -ge 2 ]] || fail "missing value for --target"
        target="$2"
        shift 2
        ;;
      --target=*)
        target="${1#*=}"
        shift
        ;;
      --skip-smoke)
        skip_smoke="true"
        shift
        ;;
      -h | --help)
        usage
        exit 0
        ;;
      *)
        fail "unknown option: $1 (run with --help for usage)"
        ;;
    esac
  done

  if [[ ! "$repo" =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]]; then
    fail "invalid --repo '${repo}': expected owner/name"
  fi
  if [[ -z "$install_dir" ]]; then
    fail "--install-dir cannot be empty"
  fi

  if [[ -z "$target" ]]; then
    target="$(detect_target)"
  else
    validate_target "$target"
  fi

  local version=""
  local download_base=""
  local allow_http="false"

  if [[ -n "$base_url" ]]; then
    if [[ "$raw_version" == "latest" ]]; then
      fail "--version latest cannot be used with --base-url; pass an explicit --version (e.g. --version 1.4.0)"
    fi
    download_base="${base_url%/}"
    allow_http="true"
    version="${raw_version#v}"
  elif [[ "$raw_version" == "latest" ]]; then
    download_base="https://github.com/${repo}/releases/latest/download"
  else
    version="${raw_version#v}"
    download_base="https://github.com/${repo}/releases/download/v${version}"
  fi

  if [[ "$raw_version" != "latest" ]]; then
    if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.-]+)?$ ]]; then
      fail "invalid --version '${raw_version}': expected semver (e.g. 1.4.0 or v1.4.0) or 'latest'"
    fi
  fi

  command -v tar >/dev/null 2>&1 || fail "tar is required to extract the release archive"

  TMP_DIR="$(mktemp -d)"
  trap 'if [[ -n "${TMP_DIR:-}" ]]; then rm -rf -- "$TMP_DIR"; fi' EXIT

  local sums_path="${TMP_DIR}/SHA256SUMS.txt"
  fetch_asset "$download_base" "SHA256SUMS.txt" "$sums_path" "$allow_http"

  local archive=""
  local expected_sha=""
  if [[ "$raw_version" == "latest" ]]; then
    local resolved
    resolved="$(resolve_latest_for_target "$sums_path" "$target")" \
      || fail "could not find a unique release tarball for target '${target}' in SHA256SUMS.txt"
    read -r version archive expected_sha <<< "$resolved"
  else
    archive="moonwater-${version}-${target}.tar.gz"
    expected_sha="$(lookup_checksum_for_exact_file "$sums_path" "$archive")" \
      || fail "could not find valid 64-hex SHA-256 digest for '${archive}' in SHA256SUMS.txt"
  fi

  local archive_path="${TMP_DIR}/${archive}"
  fetch_asset "$download_base" "$archive" "$archive_path" "$allow_http"

  local actual_sha
  actual_sha="$(compute_sha256 "$archive_path")"
  if [[ "$actual_sha" != "$expected_sha" ]]; then
    fail "SHA-256 checksum mismatch for ${archive}: expected ${expected_sha}, got ${actual_sha}. Refusing to extract."
  fi

  local extract_dir="${TMP_DIR}/extract"
  mkdir -p "$extract_dir"
  tar -xzf "$archive_path" -C "$extract_dir"

  local extracted_bin="${extract_dir}/moonwater-${version}-${target}/moonwater"
  if [[ ! -f "$extracted_bin" ]]; then
    if [[ -f "${extract_dir}/moonwater" ]]; then
      extracted_bin="${extract_dir}/moonwater"
    else
      fail "extracted archive ${archive} did not contain moonwater binary"
    fi
  fi

  mkdir -p "$install_dir"
  local dest_bin="${install_dir}/moonwater"
  local stage_bin="${install_dir}/.moonwater.tmp.$$"
  cp -- "$extracted_bin" "$stage_bin"
  chmod 0755 "$stage_bin"
  mv -f -- "$stage_bin" "$dest_bin"

  if [[ "$skip_smoke" != "true" ]]; then
    "$dest_bin" list >/dev/null || fail "post-install smoke check failed: ${dest_bin} list"
  fi

  echo "Installed moonwater v${version} (${target}) to ${dest_bin}"
  echo "Verified SHA-256: ${actual_sha}"
  case ":${PATH}:" in
    *":${install_dir}:"*) ;;
    *)
      echo "Add ${install_dir} to your PATH to run 'moonwater' directly:"
      echo "  export PATH=\"${install_dir}:\$PATH\""
      ;;
  esac
}

main "$@"
