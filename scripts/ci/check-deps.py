#!/usr/bin/env python3
"""Constitution Article 10 dependency boundary guard for Project Moonwater.

Enforces two invariants across Cargo.lock and calibration/Cargo.lock:
  1. Every shipped scientific-core crate (seqio, bedio, wasm-abi, calibration,
     and all seq-* / bed-* microtools and WASM wrappers) MUST have ZERO external
     dependencies in its transitive closure.
  2. Every external crate present in Cargo.lock MUST be explicitly allowlisted
     under a recorded ADR and ONLY reachable from approved optional adapter
     crates (never from scientific-core crates).
"""

from __future__ import annotations

import sys
import tomllib
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent

# Optional adapter crates explicitly permitted to depend on ADR-approved crates.
APPROVED_ADAPTER_CRATES: dict[str, str] = {
    "moonwater-bgzf": "ADR-0031 (shared pure-Rust SAMv1 §4.1 BGZF framing, streaming reader/inflater, and deterministic parallel writer reusing ADR-0004 flate2)",
    "moonwater-bamio": "ADR-0012 Option 2A / ADR-0031 (shared streaming SAMv1 §4.2 BAM binary reader/writer reusing moonwater-bgzf / ADR-0004 flate2)",
    "moonwater-bam-allele-counts": "ADR-0012 Option 2A (read-only SAMv1 BAM per-site allele-count adapter reusing moonwater-bamio + moonwater-vcfio)",
    "moonwater-bam-allele-counts-wasm": "ADR-0012 Option 2A (WASM moonwater-abi-v2 wrapper for bam-allele-counts)",
    "moonwater-bam-cat": "ADR-0026 (zero-recompression streaming SAMv1 BAM concatenation adapter reusing moonwater-bamio / ADR-0004 flate2)",
    "moonwater-bam-cat-wasm": "ADR-0026 (WASM moonwater-stream-v2 variadic wrapper for bam-cat)",
    "moonwater-bam-chimeric": "ADR-0018 Phase 2 (read-only SAMv1 BAM chimeric split-read & gene-fusion adapter reusing moonwater-bamio + moonwater-bedio)",
    "moonwater-bam-chimeric-wasm": "ADR-0018 Phase 2 (WASM moonwater-abi-v2 + moonwater-stream-v1 wrapper for bam-chimeric)",
    "moonwater-bam-depth": "ADR-0012 Option 2A (read-only SAMv1 BAM per-base target coverage depth adapter reusing moonwater-bamio + moonwater-bedio)",
    "moonwater-bam-depth-wasm": "ADR-0012 Option 2A (WASM moonwater-abi-v2 wrapper for bam-depth)",
    "moonwater-bam-filter": "ADR-0017 Pillar 2 (streaming SAMv1 BAM record & tag filter adapter reusing moonwater-bamio / ADR-0004 flate2)",
    "moonwater-bam-filter-wasm": "ADR-0017 Pillar 2 (WASM moonwater-abi-v1 + moonwater-stream-v1 wrapper for bam-filter)",
    "moonwater-bam-index": "ADR-0026 (single-pass streaming SAMv1 .bai / CSIv1 .csi BAM indexer reusing moonwater-bamio / ADR-0004 flate2)",
    "moonwater-bam-index-wasm": "ADR-0026 (WASM moonwater-abi-v1 + moonwater-stream-v1 wrapper for bam-index)",
    "moonwater-bam-mod-pileup": "ADR-0012 Option 2A (streaming SAMv1 §1.7 MM/ML BAM base-modification pileup adapter reusing moonwater-bamio / ADR-0004 flate2)",
    "moonwater-bam-mod-pileup-wasm": "ADR-0012 Option 2A (WASM moonwater-abi-v1 wrapper for bam-mod-pileup)",
    "moonwater-bam-redact": "ADR-0017 Pillar 2 (streaming SAMv1 BAM PHI redactor adapter reusing moonwater-bamio / ADR-0004 flate2)",
    "moonwater-bam-redact-wasm": "ADR-0017 Pillar 2 (WASM moonwater-abi-v1 + moonwater-stream-v1 wrapper for bam-redact)",
    "moonwater-bam-stats": "ADR-0012 Option 2A (read-only SAMv1 BAM adapter reusing ADR-0004 flate2)",
    "moonwater-bam-stats-wasm": "ADR-0012 Option 2A (WASM moonwater-abi-v1 wrapper for bam-stats)",
    "moonwater-bam-umi-stats": "ADR-0019 Phase 2B (streaming SAMv1 BAM UMI RX/MI family-size QC adapter reusing moonwater-bamio / ADR-0004 flate2)",
    "moonwater-bam-umi-stats-wasm": "ADR-0019 Phase 2B (WASM moonwater-abi-v1 + moonwater-stream-v1 wrapper for bam-umi-stats)",
    "moonwater-bcfio": "ADR-0019 Phase 2C / ADR-0031 (shared pure-Rust GA4GH BCFv2.2 binary reader/writer reusing moonwater-bgzf & ADR-0004 flate2)",
    "moonwater-bcf-to-vcf": "ADR-0019 Phase 2C (streaming GA4GH BCFv2.2 -> VCF 4.x adapter reusing moonwater-bcfio)",
    "moonwater-bcf-to-vcf-wasm": "ADR-0019 Phase 2C (WASM moonwater-abi-v1 + moonwater-stream-v1 wrapper for bcf-to-vcf)",
    "moonwater-vcf-to-bcf": "ADR-0019 Phase 2C (streaming VCF 4.x -> GA4GH BCFv2.2 adapter reusing moonwater-bcfio)",
    "moonwater-vcf-to-bcf-wasm": "ADR-0019 Phase 2C (WASM moonwater-abi-v1 + moonwater-stream-v1 wrapper for vcf-to-bcf)",
    "moonwater-bgzf-compress": "ADR-0012 Option 1A / ADR-0031 (SAMv1 BGZF / RFC 1952 gzip compression optional adapter reusing moonwater-bgzf / ADR-0004 flate2)",
    "moonwater-bgzf-compress-wasm": "ADR-0012 Option 1A (WASM moonwater-abi-v1 wrapper for bgzf-compress reusing ADR-0004 flate2)",
    "moonwater-gzip-decompress": "ADR-0004 (RFC 1952 gzip/BGZF optional boundary adapter)",
    "moonwater-gzip-decompress-wasm": "ADR-0004 (WASM moonwater-abi-v1 wrapper for gzip-decompress)",
    "moonwater-bam-bin-counts": "ADR-0037 (streaming SAMv1 fixed-window BAM & cfDNA fragment binner reusing moonwater-bamio + moonwater-bedio)",
    "moonwater-bam-bin-counts-wasm": "ADR-0037 (WASM moonwater-abi-v2 + moonwater-stream-v1 wrapper for bam-bin-counts)",
    "moonwater-bam-longread-qc": "ADR-0036 (streaming SAMv1 long-read & adaptive-sampling enrichment QC adapter reusing moonwater-bamio + moonwater-bedio)",
    "moonwater-bam-longread-qc-wasm": "ADR-0036 (WASM moonwater-abi-v2 + moonwater-stream-v1 wrapper for bam-longread-qc)",
    "moonwater-bam-merge": "ADR-0038 (deterministic k-way streaming SAMv1 BAM merge adapter reusing moonwater-bamio / ADR-0004 flate2)",
    "moonwater-bam-merge-wasm": "ADR-0038 (WASM moonwater-stream-v2 + zero-host-import demand-paged merge wrapper for bam-merge)",
    "moonwater-bam-sort": "ADR-0038 (deterministic bounded-spill external SAMv1 BAM sort adapter reusing moonwater-bamio + moonwater-bam-merge)",
    "moonwater-bam-sort-wasm": "ADR-0038 (WASM moonwater-abi-v1 + moonwater-stream-v1 + zero-host-import OPFS spill-sort wrapper for bam-sort)",
    "moonwater-bam-time-slice": "ADR-0036 (streaming SAMv1 st:Z: timestamp window slicer reusing moonwater-bamio / ADR-0004 flate2)",
    "moonwater-bam-time-slice-wasm": "ADR-0036 (WASM moonwater-abi-v1 + moonwater-stream-v1 wrapper for bam-time-slice)",
    "moonwater-tabix-index": "ADR-0033 (single-pass streaming BGZF Tabix .tbi / CSIv1 .csi indexer reusing moonwater-bamio / ADR-0004 flate2)",
    "moonwater-tabix-index-wasm": "ADR-0033 (WASM moonwater-abi-v1 + moonwater-stream-v1 wrapper for tabix-index)",
    "moonwater-cli": "ADR-0004 / ADR-0012 / ADR-0031 (unified CLI wiring approved optional adapters)",
}

# Exact external crate names approved under recorded ADRs (Constitution Article 10).
APPROVED_EXTERNAL_CRATES: dict[str, str] = {
    "flate2": "ADR-0004",
    "miniz_oxide": "ADR-0004 (transitive via flate2 rust_backend)",
    "crc32fast": "ADR-0004 (transitive via flate2 rust_backend)",
    "adler2": "ADR-0004 (transitive via miniz_oxide)",
    "simd-adler32": "ADR-0004 (transitive via miniz_oxide)",
    "cfg-if": "ADR-0004 (transitive via crc32fast)",
}


def load_lock(path: Path) -> tuple[dict[str, set[str]], set[str], set[str]]:
    """Return (dep_graph, workspace_packages, external_packages) from a Cargo.lock."""
    data = tomllib.loads(path.read_text(encoding="utf-8"))
    packages = data.get("package", [])
    dep_graph: dict[str, set[str]] = {}
    workspace_pkgs: set[str] = set()
    external_pkgs: set[str] = set()

    for pkg in packages:
        name = pkg["name"]
        if "source" in pkg:
            external_pkgs.add(name)
        else:
            workspace_pkgs.add(name)
        deps: set[str] = set()
        for raw_dep in pkg.get("dependencies", []):
            # Cargo.lock entries are either "crate-name" or "crate-name 1.2.3"
            deps.add(raw_dep.split()[0])
        dep_graph.setdefault(name, set()).update(deps)

    return dep_graph, workspace_pkgs, external_pkgs


def transitive_external_deps(
    root: str, dep_graph: dict[str, set[str]], external_pkgs: set[str]
) -> set[str]:
    visited: set[str] = set()
    stack = [root]
    found_external: set[str] = set()
    while stack:
        node = stack.pop()
        if node in visited:
            continue
        visited.add(node)
        for dep in dep_graph.get(node, ()):
            if dep in external_pkgs:
                found_external.add(dep)
            if dep not in visited:
                stack.append(dep)
    return found_external


def main() -> int:
    errors: list[str] = []

    # 1. Check root workspace Cargo.lock
    root_lock = REPO_ROOT / "Cargo.lock"
    dep_graph, workspace_pkgs, external_pkgs = load_lock(root_lock)

    unapproved_external = sorted(external_pkgs - set(APPROVED_EXTERNAL_CRATES))
    if unapproved_external:
        errors.append(
            "Unapproved external crates in Cargo.lock (Constitution Article 10 requires a recorded ADR): "
            + ", ".join(unapproved_external)
        )

    for pkg in sorted(workspace_pkgs):
        ext = sorted(transitive_external_deps(pkg, dep_graph, external_pkgs))
        if ext and pkg not in APPROVED_ADAPTER_CRATES:
            errors.append(
                f"Scientific-core crate `{pkg}` MUST have 0 external dependencies, "
                f"but transitively depends on: {', '.join(ext)}"
            )

    # 2. Check calibration/Cargo.lock (must have 0 external dependencies)
    cal_lock = REPO_ROOT / "calibration" / "Cargo.lock"
    if cal_lock.exists():
        _, _, cal_external = load_lock(cal_lock)
        if cal_external:
            errors.append(
                "calibration/Cargo.lock MUST have 0 external dependencies, found: "
                + ", ".join(sorted(cal_external))
            )

    if errors:
        print("FAIL Constitution Article 10 dependency check:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    core_crates = sorted(workspace_pkgs - set(APPROVED_ADAPTER_CRATES))
    print(
        f"PASS dependency guard: {len(core_crates)} scientific-core crates have 0 external deps; "
        f"{len(external_pkgs)} ADR-0004 external crates isolated to {len(APPROVED_ADAPTER_CRATES)} adapter/CLI crates."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
