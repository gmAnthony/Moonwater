# syntax=docker/dockerfile:1.7

# Project Moonwater — Multi-target OCI Image
#
# Targets:
#   - `scratch` (default): `FROM scratch` static musl binary (~4-6 MiB), zero shell,
#     zero OS packages, non-root UID 65532. Ideal for direct `docker run`, Kubernetes,
#     air-gapped execution, and sandboxed AI-agent runners.
#   - `workflow`: Minimal `alpine:3.21` + `bash` + static `moonwater` binary (~12-15 MiB)
#     without an ENTRYPOINT override, ready for Nextflow/nf-core, Snakemake, WDL
#     (Cromwell / miniwdl / Terra), and Apptainer/Singularity task wrappers that invoke
#     `/bin/bash`.

ARG RUST_VERSION=1.97.0
ARG ALPINE_VERSION=3.21

FROM rust:${RUST_VERSION}-alpine AS builder

WORKDIR /src

# Copy Cargo workspace manifests and crate sources only (see .dockerignore).
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY recipes ./recipes
COPY LICENSE-MIT LICENSE-APACHE ./

ENV CARGO_INCREMENTAL=0 \
    CARGO_TERM_COLOR=always \
    CARGO_PROFILE_RELEASE_STRIP=symbols \
    RUSTFLAGS="-C target-feature=+crt-static"

# Build a 100% statically linked musl binary (0 external C libraries).
RUN set -eu; \
    cargo build --release --locked -p moonwater-cli --bin moonwater; \
    mkdir -p /out; \
    cp /src/target/release/moonwater /out/moonwater; \
    chmod 0755 /out/moonwater; \
    # Verify the binary has zero dynamic library dependencies.
    if ldd /out/moonwater 2>&1 | grep -q '=>'; then \
      echo "ERROR: /out/moonwater is dynamically linked:" >&2; \
      ldd /out/moonwater >&2; \
      exit 1; \
    fi; \
    # Build-time functional smoke check inside the builder stage.
    /out/moonwater list > /dev/null; \
    /out/moonwater vendor --list > /dev/null; \
    /out/moonwater check-recipe /src/recipes/vcf-filter-and-stats.json > /dev/null; \
    ls -lh /out/moonwater

# ---------------------------------------------------------------------------
# Target: workflow — Nextflow / Snakemake / WDL / Singularity-compatible image
# ---------------------------------------------------------------------------
FROM alpine:${ALPINE_VERSION} AS workflow

LABEL org.opencontainers.image.title="Project Moonwater (Workflow Engine Image)" \
      org.opencontainers.image.description="Zero-dependency, #![forbid(unsafe_code)] Rust bioinformatics microtools and DAG recipe runner with /bin/bash for Nextflow, Snakemake, WDL, and Apptainer/Singularity." \
      org.opencontainers.image.url="https://www.moonwater.dev" \
      org.opencontainers.image.documentation="https://www.moonwater.dev/about/agents" \
      org.opencontainers.image.source="https://github.com/gmAnthony/Moonwater" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0"

RUN apk add --no-cache bash

COPY --from=builder --chmod=0755 /out/moonwater /usr/local/bin/moonwater
COPY --from=builder /src/LICENSE-MIT /licenses/LICENSE-MIT
COPY --from=builder /src/LICENSE-APACHE /licenses/LICENSE-APACHE

WORKDIR /work

# ---------------------------------------------------------------------------
# Target: scratch (default) — Zero-shell FROM scratch static binary image
# ---------------------------------------------------------------------------
FROM scratch AS scratch

LABEL org.opencontainers.image.title="Project Moonwater" \
      org.opencontainers.image.description="Minimal FROM scratch static musl OCI image for Project Moonwater deterministic bioinformatics microtools (zero shell, zero C libraries, offline)." \
      org.opencontainers.image.url="https://www.moonwater.dev" \
      org.opencontainers.image.documentation="https://www.moonwater.dev/about/agents" \
      org.opencontainers.image.source="https://github.com/gmAnthony/Moonwater" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0"

COPY --from=builder --chmod=0755 /out/moonwater /usr/local/bin/moonwater
COPY --from=builder /src/LICENSE-MIT /licenses/LICENSE-MIT
COPY --from=builder /src/LICENSE-APACHE /licenses/LICENSE-APACHE

USER 65532:65532
ENTRYPOINT ["/usr/local/bin/moonwater"]
CMD ["--help"]
