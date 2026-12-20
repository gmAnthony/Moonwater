# Project Moonwater Constitution

Version 0.8 | 20 December 2026 | Founding maintainer: [Anthony Miller](https://github.com/gmAnthony)

This edition amends Moonwater Constitution 0.7 (20 December 2026). It is a
governing design policy, not a claim of biological or clinical validation.
Project Moonwater ships zero-dependency shared format crates (`seqio`, `bedio`,
`vcfio`, `gffio`), optional pure-Rust BAM (`bamio`) and BCF2 (`bcfio`) crates
(reusing the ADR-0004 `flate2` boundary), 42 microtools across nine domains and
16 curated recipes — all **42/42 microtools and 16/16 recipes frozen at `1.0.0`
`released`** (`0` `experimental`) under ADR-0015, ADR-0023, and ADR-0024 —
placement-aware wave streaming and deterministic multi-threading, 32 streaming
zero-host-import WebAssembly modules (`moonwater-stream-v1`) plus compiled
browser WASM (`moonwater-stream-v1` + `moonwater-abi-v2`), self-certifying NIST
FIPS 180-4 SHA-256 provenance receipts, 40 Lean 4 specification proofs, Article
13 Phase D local recipe compilation (`moonwater compile-recipe`, ADR-0022), a
zero-network offline MCP stdio server (`moonwater mcp`, ADR-0022) with client
templates (`examples/mcp/`), a zero-third-party composite GitHub Action
(`action.yml`, ADR-0024), a typed Python SDK (`moonwater` on PyPI,
`Development Status :: 5 - Production/Stable`), an embeddable JS/TS SDK
(`@moonwater/wasm` on npm), 4-target prebuilt native CLI archives, signed OCI
images, and LMIC air-gapped offline bundles on GitHub Releases, and the local
WebAssembly catalog ([moonwater.dev](https://www.moonwater.dev)). Every shipped
tool and recipe retains `scientificValidation: "not-provided"`. This Markdown
file in the public repository ([github.com/gmAnthony/Moonwater](https://github.com/gmAnthony/Moonwater))
is the authoritative editable source.

## Purpose

Project Moonwater reduces the routine engineering required to build trustworthy
bioinformatics pipelines. It supplies portable, independently useful,
self-contained microtools, explicit data contracts, reusable scientific
operations, and evidence about their behavior. Researchers should spend more
time studying their data, choosing methods, and fitting and evaluating models,
and less time rebuilding parsers, conversions, preprocessing, and deployment
glue.

Moonwater aims to be clean, minimal, and directly inspectable—closer in spirit
to `shadcn/ui` for bioinformatics than to a monolithic framework or an opaque
dependency tree. Each core microtool should be concise and self-contained enough
that a researcher or developer can read its source, audit every assumption, and
either adopt it via a crate/CLI/WASM artifact or copy the source directly into
their own codebase to adapt.

Changing model weights is not a substitute for choosing appropriate
preprocessing, study design, or scientific validation. Moonwater makes those
choices visible and reusable; it does not make them disappear.

Initial users are researchers, clinical bioinformaticians, and research
developers working in applied bioinformatics. This identifies an audience, not
an institutional affiliation or endorsement.

Moonwater is a library, a set of inspectable microtools, and thin interfaces. It
integrates with existing workflow engines and execution environments. It is not
a new workflow scheduler, hosted analysis service, universal model framework, or
promise to cover every domain immediately.

A companion website catalogs tools, shows source code and validation evidence,
runs local browser demonstrations on small fixtures, composes recipes, and
distributes artifacts. Local compilation is the default path for compiled
recipes; an optional build service may compile selected tools later, but never
becomes a hosted biological-data analysis service. The core remains fully usable
without the website.

## Terms

- **Microtool**: a focused operation with a versioned contract, usable
  independently as a crate, CLI/WASM artifact, or inspectable source module.
- **Scientific contract**: inputs, semantics, algorithm or reference,
  parameters, supported cases, errors, numerical guarantees, and validation
  evidence.
- **Shared type**: a versioned data structure with explicit meaning and
  invariants; not necessarily a table.
- **Recipe**: a pinned composition of compatible tools and their scientific
  configuration. It may describe branches and multi-input steps without becoming
  a scheduler.
- **Execution configuration**: explicit resource limits and execution choices,
  separate from scientific parameters.
- **Model package**: fitted parameters, preprocessing requirements, feature
  identity/order, supported execution profile, output interpretation, and
  provenance.
- **Reference asset**: fixed data with identity, version, content hash, and
  use/distribution rights.
- **Golden**: an output from a pinned reference on a fixed input. It
  demonstrates observed compatibility, not universal correctness.
- **Variant**: a separately identified, independently validated scientific
  behavior.
- **Compiled recipe**: a target-specific artifact assembled from pinned
  microtool implementations, with a public recipe-level interface and preserved
  component identities.
- **Fusion**: an execution optimization that eliminates eligible intermediate
  storage or repeated passes while preserving declared scientific semantics.
  Linking alone does not imply fusion.

## Article 1. Priorities and trade-offs

Resolve conflicts in this order:

1. **Correct and scientifically explicit**: behavior is specified, validated,
   and honestly described.
2. **Private and controlled**: core execution does not transmit data or acquire
   ambient privileges.
3. **Reproducible and portable**: supported environments preserve the declared
   scientific contract.
4. **Self-contained and lean**: minimize external dependence, resource cost, and
   maintenance burden.
5. **Composable**: compatible tools work together without unnecessary coupling.
6. **Usable**: researchers can inspect, copy, install, understand, and adopt
   individual tools easily.

Lower priorities remain engineering requirements. A trade-off must name the
affected priorities and supply evidence. A smaller dependency count does not
justify a less trustworthy implementation. A faster implementation does not
justify an undocumented scientific change.

## Article 2. Evidence before claims

Every tool names a written specification, pinned reference implementation, or
both. The contract states which is authoritative when they differ. If that
choice is unresolved, the affected scientific behavior cannot ship.

Validation must combine the applicable forms of evidence: reference goldens;
independently derived small examples; invariants and property tests;
malformed-input tests; representative datasets; and end-to-end integration
tests. Parsers and unsafe boundaries require fuzzing appropriate to their attack
surface. Existing reference bugs must be documented, not silently copied or
silently corrected.

Reference-compatible behavior and improved scientific methods are separate
variants. A proposed improvement requires its own rationale and validation; it
must not quietly replace the compatibility variant. Agreement with a reference
does not prove better biological accuracy. Accuracy claims require suitable
independent datasets and evaluation design.

Tolerances are written before implementation acceptance, justified by reference
variability, numerical analysis, and downstream decision sensitivity. A failed
test is not a reason to widen a tolerance. Every accepted divergence records its
measured scope and human approval. Scientific disagreements always require human
involvement.

## Article 3. Privacy and execution boundaries

Core tools have no network capability, telemetry, update checks, or implicit
asset downloads. They receive data and return results inside the execution
boundary chosen by the user: a workstation, browser, server, or authorized cloud
environment.

Cloud execution is compatible with this rule when the user deliberately places
data there. Moonwater itself must not move that data to another service.
Adapters may perform explicitly authorized input/output, but must preserve
declared privacy boundaries. Browser shells must avoid third-party scripts,
analytics, and remote requests during analysis. No-network enforcement includes
adapters, not just Rust source inspection.

Required assets are prepared before analysis and verified against their pinned
hashes. Every released tool must run offline once its declared inputs and assets
are provisioned. Optional acquisition utilities remain outside the analysis core
and cannot fetch silently during a run.

Development privacy is a separate boundary: permission to process a dataset does
not imply permission to send it to a cloud coding agent. Agents use synthetic,
appropriately licensed public, or explicitly authorized development data.
Restricted data and identifying logs remain in approved environments.

## Article 4. Explicit inputs, outputs, and provenance

Scientific configuration is typed, versioned, and fully resolved. No environment
variable, global setting, clock, hidden default, or automatically selected
backend may silently change scientific behavior. Randomness requires an explicit
algorithm and seed.

Record tool and algorithm versions; resolved scientific configuration; recipe,
model, and asset identities/hashes; input identity policy; and imported-data
declarations. Record compiler/build identity, target, numerical profile,
execution settings, and relevant warnings in execution provenance. Full-file
input hashing may be expensive for indexed access: each recipe must declare
whether it uses a complete digest, a manifest, or a weaker source identifier. Do
not imply equivalence between these evidence levels.

Separate the scientific result from the execution envelope. A stable result
schema and canonical serialization define what is compared or hashed.
Timestamps, paths, hardware descriptions, and performance measurements belong in
the envelope and do not participate in scientific equality unless explicitly
required.

Hashes detect changed content; they do not establish publisher identity. Release
authenticity requires a separately documented verification mechanism.

## Article 5. Portability and numerical guarantees

The same scientific implementation must support native and WebAssembly targets
within each tool's published support matrix. Cloud deployment is a deployment of
a supported target, not a different scientific implementation. A release
identifies tested OS/architecture targets, browser environments, compiler
settings, and numerical profiles. Untested targets are not advertised as
supported.

Every tool declares one of these numerical profiles:

- **Exact**: identical canonical scientific-result bytes across certified
  targets for the same inputs, scientific configuration, and algorithm version.
  Prefer this for integer counts, identifiers, discrete transforms, and suitable
  deterministic algorithms.
- **Numerically equivalent**: floating-point outputs meet approved
  absolute/relative bounds across certified targets; handling of missing values,
  NaNs, infinities, and signed zero is specified. Categorical decisions and
  threshold crossings have separate acceptance criteria and may not be excused
  by a numeric tolerance alone.

Both profiles require a repeatability guarantee within a pinned supported
execution configuration. Cross-target byte identity is opt-in where feasible and
useful, not a blanket guarantee for every floating-point computation. Reference
agreement is checked separately using its own justified contract.

Precision, reduction order, math implementations, tie-breaking, and
serialization must be explicit. No unreviewed fast-math, relaxed SIMD,
platform-specific approximation, or nondeterministic reduction. A numerically
equivalent profile is not permission for arbitrary variation.

Execution settings may change buffering, memory use, scheduling, or permitted
temporary storage; they must not change the scientific method. Chunking and
scheduling invariance are tested under the declared profile, including discrete
output decisions. A setting that changes precision, sampling, thresholds, or
approximation is scientific configuration or a named variant. If the environment
cannot satisfy the contract, fail clearly rather than silently degrade results.

## Article 6. Composable contracts and bounded execution

A tool has one coherent responsibility. Multi-input operations and multiple
related outputs are allowed when inherent to that responsibility. Pure
transforms perform no filesystem or network I/O; readers, writers, and execution
adapters own those boundaries.

Compose scientific responsibilities; configure their parameters. Different
workflows and scientific policies must remain explicit operations or named
variants rather than be concealed behind sprawling flags. Ordinary parameters
remain configuration. Provide curated recipes and convenient composite
interfaces so researchers need not assemble every step themselves.

Microtools are logical units of behavior, adoption, and validation, not
mandatory process, package, allocation, or separately loaded module boundaries.
Keep tools small, legible, and self-contained when their contracts are coherent;
do not fragment a responsibility solely to reduce line count. Each public
microtool remains independently accessible through documented supported
interfaces and inspectable source. Individual and composed artifacts use the
same implementation; a user may copy a single tool's source, use one binary or
crate, or assemble a whole recipe.

Types carry domain meaning: assembly/reference identity, coordinate convention,
strand, units, null semantics, feature/sample identifiers, and relevant
preprocessing state. Compatible contracts compose; arbitrary tools need not
accept each other's outputs. Import adapters validate externally supplied data
and distinguish declared history from verified history. Adoption of one tool
must not require running the entire ecosystem.

Use Arrow-compatible columnar layouts where they fit tabular data and
interoperability needs. Do not force sequences, graphs, sparse structures, or
tensors into one table abstraction. Define a supported Arrow subset and
ownership/lifetime rules before exposing it. Zero-copy claims must name the
actual shared-memory boundary and account for required copies elsewhere.

Offer batch and streaming interfaces where appropriate. Small per-read batches
may be shared without materializing a complete dataset. Fused execution must
preserve logical tool boundaries, provenance, and tested equivalence to the
unfused composition.

Each streaming contract declares sorting/index requirements, state complexity,
maximum supported item sizes, target-set dependence, flushing rules, and
temporary-storage policy. Global operations may require bounded materialization,
multiple passes, or external storage. Do not promise memory independent of input
size without the necessary assumptions. Check sizes and arithmetic before
allocation; reject requests that exceed declared limits.

## Article 7. Scientific configuration and models

Parameters fitted to data belong in model packages or fitted-transform assets.
Human-chosen scientific decisions belong in recipes. Values estimated from the
current input belong in tool outputs/provenance, together with the estimation
method and its configuration. Resource settings belong in execution
configuration.

Model packages declare feature order, missingness/imputation rules, training
preprocessing requirements, compatible upstream model families/versions where
relevant, supported types/shapes, output semantics, and validation data
provenance. Input contracts distinguish supported, unsupported, and unknown
provenance. Unknown history must never be silently treated as verified
compatibility.

Training, cross-validation, cohort-level transforms, and multi-sample inference
are allowed as separately scoped tools. They must declare fitting boundaries
and prevent unintended use of evaluation data during fitting. A single-sample
recipe must not pretend to reproduce a cohort-dependent procedure.

Folding fitted transforms into a model graph is optional and must be validated.
Otherwise, package those transforms explicitly. A model runner supports a
published execution profile, not arbitrary models. Validate original, exported,
simplified, and deployed representations at each applicable boundary.

## Article 8. Recipes and reference assets

Pin tools, scientific configuration, model packages, and reference assets to
immutable identities. Use content hashes without circular definitions: define
manifest hashing and dependency direction explicitly. A recipe can reference
asset and model hashes without requiring every referenced object to hash the
recipe in return.

Use established interchange formats where appropriate. Version schemas for
Moonwater recipe, result, and model manifests; being expressed in JSON does not
remove the need to maintain those schemas. Avoid new general-purpose binary
formats unless a documented, approved requirement justifies one.

Each asset records origin, version, transformation history, and use/distribution
permissions. Availability on the internet is not permission to redistribute.
Build-time conversion is part of the trusted scientific pipeline and requires
reproducible scripts and validation.

## Article 9. Measured efficiency

Benchmark representative workloads for elapsed time, throughput, peak memory,
artifact size, startup, and relevant data-copy costs. Separate model/asset sizes
from executable sizes. Compare equivalent scientific behavior on comparable
hardware and execution settings; distinguish single-thread core performance from
complete pipeline performance.

Phase 0 establishes measured budgets. Earlier values such as a 100 MB array
budget, 256 MB nanopore budget, 1 GB browser budget, and per-module size
ceilings are hypotheses, not accepted results or universal promises.

A repeatable regression beyond the agreed noise allowance and 5% review trigger
requires an explanation and maintainer disposition. Use controlled runners and
repeated measurements. Do not ratchet ceilings automatically to a single
favorable measurement or block on noisy shared-runner timings alone.

Core algorithms do not create hidden threads or require a language
runtime/garbage collector. Runners may coordinate independent work using
explicit settings. Host-language bindings naturally execute inside their hosts.
A model executor is permitted; this article excludes bundling an unnecessary
general-purpose language runtime, not all graph execution.

## Article 10. Strong self-containment, deliberate exceptions

Default to zero external dependencies in the shipped scientific core. Owning the
code is a deliberate project commitment so microtools stay optimized, portable,
verifiable, accurate, and directly copy-pasteable without pulling in
uncontrollable transitive trees.

Only consider an external dependency when replicating the needed capability
cleanly would require more than a few days of focused engineering or involves
specialized, high-risk machinery (for example, DEFLATE/BGZF decompression,
BAM/CRAM decoding, ONNX inference, or cryptographic primitives). Convenience,
idiomatic boilerplate reduction, or popularity are not valid reasons to add a
shipped-core dependency.

Own Moonwater's scientific contracts, composition rules, validation evidence,
and behavior decisions. Format readers and scientific primitives default to
owned, dependency-free code; using an external dependency is an exception
requiring a recorded maintainer decision, not the default architecture.

Classify dependencies separately:

- **Shipped core**: compiled into microtool libraries/WASM. Zero dependencies by
  default; any exception must be pure Rust (unless explicitly justified),
  support required targets, and enable only minimal necessary features.
- **Optional adapter**: CLI wrappers, decompression shims (e.g., wrapping
  `BufRead` with a gzip decoder outside a plain-text parser crate), Python/R
  bindings, or workflow bridges.
- **Build-time**: code generators, catalog sealing, and web build tooling.
- **Test/oracle**: reference tools (e.g., `seqkit`, Biopython), fuzzing
  harnesses, and differential test runners.

For each proposed dependency record exact version, transitive closure, license,
native/WASM support, shipped size, build requirements, security/maintenance
history, alternatives, and replacement/fork strategy. Build and test
dependencies also execute code and must be controlled even when not distributed.

Pin and vendor approved dependencies where permitted. Maintain a bill of
materials and license notices. No floating upgrades, unexpected network
resolution during release builds, or unreviewed transitive additions. Monitor
dependencies and owned code for defects; vendoring freezes source, not
responsibility.

Custom parsers, decompression, hashing, ABI handling, and numerical routines
require proportional validation. Correctness, robustness, and maintenance cost
are first-class criteria, not just throughput. Approve a replacement only after
evidence shows it satisfies the contract and materially serves project goals. No
particular dependency, including `libm`, is preapproved by this constitution.

## Article 11. One core, practical interfaces, and inspectable source

Rust is the chosen implementation language for the scientific core. This is a
project decision, not a claim that no other language could work. Keep domain
modules separable from infrastructure; domain-specific types (for example,
methylation types) must not become mandatory foundations for unrelated domains.

Adapters contain conversion, resource handling, and orchestration, but no
alternative scientific algorithms. Prioritize researcher adoption through
inspectable source, a CLI, and a Python interface while testing native and WASM
builds early. R, JavaScript packaging, and workflow-specific adapters follow
demonstrated demand. The exact launch interface set remains a planning decision.

Public interfaces define ownership, lifetimes, errors, cancellation where
applicable, and compatibility. Invalid input returns structured errors rather
than intentional panics. Global process failures such as host termination cannot
be universally prevented; document limits and guard avoidable allocation
failures. Unsafe code requires a written safety argument and independent review,
with human approval of new unsafe boundaries.

### Source visibility, copy-paste provenance, and licensing

Moonwater core microtools are published as **public, inspectable, copy-pasteable
source** dual-licensed under **`MIT OR Apache-2.0`** (maintainer decision
recorded in `docs/decisions/0001-licensing-source-model-and-first-tool.md`). A
small invited maintainer group controls changes to the canonical repository
(open source, curated maintenance).

To preserve scientific honesty when source is copied into another project, each
copyable microtool source module carries a concise provenance header stating its
tool ID, exact version, contract reference, license, and a clear notice that
modifying the file invalidates upstream Moonwater conformance evidence until
re-validated.

Optional private extensions, model weights, or restricted datasets remain
permitted and keep explicit redistribution metadata (`allowed`, `restricted`, or
`unknown`). Public availability of core microtools does not imply permission to
redistribute every model or dataset. Agents must never change a license or
reclassify redistribution rights without explicit maintainer approval.

## Article 12. Versioning, human authority, and release

Version scientific behavior, public APIs, schemas, assets, and model packages
explicitly. Breaking API/schema changes or changes to the declared scientific
result contract require the corresponding major version change; during `0.x`,
use and publish an explicit breaking-change policy. A provenance version-string
update alone is not a scientific breaking change. Numeric changes within an
existing approved equivalence profile still require regression evidence and
release notes.

Recipes pin exact component versions. A coordinated workspace release is allowed
without forcing every unchanged component to change its scientific identity.
Keep old pinned combinations reproducible within the published support/retention
policy. Every release includes compatibility declarations, known divergences,
benchmark evidence, dependency inventory, and permitted asset redistribution.

AI agents may research, implement, test, review, and prepare releases within
approved contracts. Humans own scientific interpretations, disputed reference
behavior, tolerances, accepted divergences, dependencies, licenses, public
claims, and publication. Agents may propose changes to these policies but cannot
approve their own exceptions or weaken acceptance gates.

[Anthony Miller](https://github.com/gmAnthony) is the initial decision owner and may designate scientific
reviewers and additional maintainers. A scientific question outside the
available human expertise remains unresolved until a qualified reviewer is
available. Lack of an answer is not approval.

Amendments and exceptions are versioned decisions naming rationale, evidence,
scope, owner, and review date. Changes to Article 1 require approval from all
designated core maintainers. Other amendments require the designated maintainer
approval; scientific amendments also require the designated scientific reviewer.
Until roles are assigned, [Anthony](https://github.com/gmAnthony) coordinates those decisions. Routine
implementation work inside an approved contract does not require repeated
permission.

## Article 13. Compiled recipes and the evidence catalog

The catalog presents microtools and curated recipes as reusable, inspectable
scientific components. A researcher may copy a tool's source directly, use a
tool alone via crate/CLI/WASM, compose tools in an existing workflow, or build a
compiled recipe artifact containing compatible selected tools. The website saves
and exports a versioned recipe; it must not become the sole location of pipeline
definitions or scientific configuration.

Compilation resolves a typed recipe against a trusted registry of pinned tools,
checks structural and domain contracts, and generates adapter code calling the
selected implementations directly. **Local compilation** (using standard Rust
toolchains or a local Moonwater CLI against pinned source) is the primary
mechanism, guaranteeing offline reproducibility and zero server exposure. An
optional hosted builder may be added later only when concrete demand and
security budgets justify it. The compiled artifact may be a WASM module, native
library, language package, or executable for a declared supported target. One
native binary is not promised to run on every OS or architecture.

Minimize expensive boundaries inside a compiled recipe. Prefer shared in-process
representations and avoid unnecessary serialization, host-language round trips,
process launches, and intermediate files. Do not assert that every boundary
disappears: ABI adapters, ownership rules, data-dependent algorithms, and
external I/O may still impose costs. Ordinary direct function calls can already
be inexpensive; a microtool architecture does not inherently require poor
performance.

Distinguish bundling/linking, compiler optimization, and algorithmic fusion.
Combining tools into one module does not automatically eliminate their
intermediate buffers or multiple passes. Support fusion only through documented,
validated execution plans. Global reductions, sorting, incompatible layouts, and
branching may require buffering or synchronization. Floating-point operation
order, missingness, errors, and categorical decisions must preserve the recipe's
numerical contract. Benchmark actual effects rather than advertising universal
zero-overhead composition.

Compiled artifacts retain the logical recipe, component versions, resolved
scientific parameters, model/asset hashes, schema versions, and execution
profile. Record builder version, toolchain, target/ABI, optimization settings,
and artifact hash in a build manifest. Cache identity includes all
build-affecting inputs; provenance must identify the artifact actually executed.
Retain a reference execution path and an optional diagnostic mode to inspect
intermediate steps without forcing those intermediates to be materialized in
production.

Validation has distinct scopes: component conformance, composition contract
checks, optimized-versus-reference execution equivalence, and scientific
validation of the whole workflow. Compatible types and passing component goldens
do not establish biological validity of an arbitrary recipe. Catalog badges and
download reports must state the exact scope, tool/recipe version, target,
reference, fixture provenance, tolerance, date, and limitations. New combinations
must not inherit a blanket scientifically-validated badge. Per-build checks
complement validated compilation rules; they do not exhaustively prove every
possible composition.

Tool pages should show purpose, inspectable source (where redistribution is
allowed), input/output contracts, supported policies, examples, errors, known
divergences, golden comparisons, benchmark conditions, supported targets, and
download interfaces. Runnable WASM examples use small synthetic or appropriately
licensed public fixtures and show expected versus observed outputs. Distinguish
precomputed CI evidence from a demonstration freshly executed in the browser.
Download all required demo resources before offline execution; apply Article 3
to local analysis sessions.

If an optional hosted builder is ever deployed, it accepts validated recipe
descriptions and permitted build metadata, never arbitrary code or arbitrary
dependency sources, and runs with bounded resources, isolated workers,
controlled toolchains, and no access to researcher datasets. A build request can
itself reveal sensitive configuration; disclose what is sent, and keep private
weights and assets local by default.

Website, compiler, and test infrastructure dependencies are tracked separately
from shipped scientific-core dependencies, with the review rules of Article 10.
Optional private extensions or restricted assets keep explicit distribution
rights without undermining the inspectability of public core microtools.

## Adoption notes and first milestones

This constitution supersedes conflicting rules in earlier editions. The
historical Initial release inventory remains a candidate backlog, not a
commitment to 21 tools, five foundations, four adapters, custom DEFLATE, or a
custom ONNX engine.

Current sequence:

1. **Core microtools, shared plumbing, local recipe compilation & public distribution (in place)**: public
   Cargo workspace ([github.com/gmAnthony/Moonwater](https://github.com/gmAnthony/Moonwater))
   with zero-dependency format crates (`seqio`, `bedio`, `vcfio`, `gffio`),
   optional pure-Rust `bamio` and `bcfio` (reusing ADR-0004 `flate2`), 42
   microtools across nine domains and 16 curated recipes — all **42/42 microtools
   and 16/16 recipes frozen at `1.0.0` `released`** (`0` `experimental`) under
   ADR-0015, ADR-0023, and ADR-0024 — placement-aware wave streaming and
   deterministic `--threads`, 32 streaming zero-host-import WebAssembly modules
   (`moonwater-stream-v1`) plus compiled browser WASM (`moonwater-stream-v1` +
   `moonwater-abi-v2`), NIST FIPS 180-4 SHA-256 provenance receipts, 40 Lean 4
   specification proofs, Article 13 Phase D local recipe compilation
   (`moonwater compile-recipe`, ADR-0022), zero-network offline MCP stdio server
   (`moonwater mcp`, ADR-0022) with client templates (`examples/mcp/`),
   zero-third-party composite GitHub Action (`action.yml`, ADR-0024), typed
   Python (`moonwater` on PyPI, `Development Status :: 5 - Production/Stable`) and
   JS/TS (`@moonwater/wasm` on npm) SDKs, 4-target prebuilt CLI + signed OCI
   containers + LMIC offline bundles on GitHub Releases, and the companion WASM
   catalog ([moonwater.dev](https://www.moonwater.dev)).
2. **Verification depth & workflow ecosystem integration (active)**:
   differential characterization and randomized fuzzing against established
   community tools (`seqkit`, `bedtools`, `bcftools`, `samtools`, `tabix`,
   `bgzip`), reproducible Lab IQ/OQ reports
   (`validation/tier2b/run_conformance.py --report-md`), signed multi-arch OCI
   containers and Nextflow/Snakemake/WDL Pre-Flight QC subworkflows
   (`examples/workflows/`), composite GitHub Action (`action.yml`), and
   `v1.7.0` cohort/compiled-recipe benchmarks
   (`benchmarks/results/v1.7.0-cohort-and-compiled-quick.md`).
3. **Composable substrate for larger tools**: supply auditable microtools,
   explicit contracts, and verification primitives that domain experts,
   clinical labs, LMIC researchers, and AI agents can compose into larger tools
   and workflows—integrating with or contributing upstream to established
   domain engines rather than creating unvalidated lookalike forks.

The companion [Roadmap](docs/roadmap.md) records current priorities and scope
boundaries, the [Agentic Development Guide](docs/agentic-development.md) turns
this policy into task and review procedures, and the
[Catalog Specification](docs/catalog-specification.md) defines the companion
catalog website.

## Amendment summary

### Version 0.8 (20 December 2026)

- Updates project status and adoption sequence to reflect the **`v1.7.0`**
  full-catalog **`1.0.0` freeze** (**42 / 42 microtools and 16 / 16 curated
  recipes frozen at `1.0.0` `released`, `0` `experimental`** under ADR-0015,
  ADR-0023, and ADR-0024, graduating `moonwater.mlp-infer` and both Nanopore
  recipes conditional on soak Gates 1–5), compiled browser WASM
  (`moonwater-stream-v1` + `moonwater-abi-v2`), crash-resumable opt-in OPFS
  `StageCut` + disk-sink Recipe Runner with route code-splitting, the `bcfio`
  `is_limit()` I/O exit-code fix, the zero-third-party composite GitHub Action
  (`action.yml` + `scripts/ci/test-action.py`), and offline read-only MCP
  client templates (`examples/mcp/` + `examples/mcp/test_mcp_configs.py`)—while
  preserving **0 new external dependencies**, `#![forbid(unsafe_code)]`, **0
  WASM host imports**, **0 network capability**, **40 Lean 4 proofs**, and
  `scientificValidation: "not-provided"` across every shipped tool and recipe.
- Leaves all 13 constitutional articles unchanged.

### Version 0.7 (20 December 2026)

- Updates project status and adoption sequence to reflect the consolidated
  `v1.6.0` workspace (**42 microtools**: **41 `released` Tier A microtools**
  and **14 `released` curated recipes** frozen at `1.0.0` under ADR-0015 and
  ADR-0023; **1 `experimental` Tier B tool** `moonwater.mlp-infer@0.1.0` and
  its **2 `experimental` Nanopore MLP recipes**), `seqio`/`bedio`/`vcfio`/`gffio`
  + optional pure-Rust `bamio`/`bcfio`, **32 streaming `moonwater-stream-v1`
  WASM modules**, **40 Lean 4 proofs**, Article 13 Phase D local recipe
  compilation (`moonwater compile-recipe`, ADR-0022), zero-network offline MCP
  stdio server (`moonwater mcp`, ADR-0022), 4-target releases & static musl
  Linux `pip` wheels (`Development Status :: 5 - Production/Stable`), signed OCI
  containers, and workflow subworkflows/IQ-OQ templates—while preserving
  `scientificValidation: "not-provided"` across every shipped tool and recipe.
- Leaves all 13 constitutional articles unchanged.

### Version 0.6 (15 December 2026)

- Updates project status and adoption sequence to reflect the shipped `v1.1.0`
  workspace (32 `released` Tier A microtools and 12 `released` curated recipes
  frozen at `1.0.0` under ADR-0015, 1 `experimental` Tier B tool
  `moonwater.mlp-infer@0.1.0`, `seqio`/`bedio`/`vcfio`/`gffio` + optional
  `bamio`, 18 streaming `moonwater-stream-v1` WASM modules, 24 Lean 4 proofs,
  NIST FIPS 180-4 SHA-256 verification, public GitHub repository & Releases,
  PyPI `moonwater`, and npm `@moonwater/wasm`), while preserving
  `scientificValidation: "not-provided"` across every shipped tool and recipe.
- Leaves all 13 constitutional articles unchanged.

### Version 0.5 (9 December 2026)

- Updates project status and adoption sequence to reflect the shipped `v0.1.0`
  and `v0.2.0` workspace (14 experimental microtools, 6 curated recipes,
  `seqio`/`bedio`/`vcfio`, Layer 1/2 concurrency, provenance receipts, and the
  live `moonwater.dev` catalog) while preserving `scientificValidation:
  "not-provided"`.
- Removes project-specific classifier references so the Constitution stands as
  a clean, general public governance policy for Moonwater.
- Links the public [Roadmap](docs/roadmap.md) and reinforces Moonwater's role
  as auditable microtool and verification infrastructure rather than unvalidated
  lookalike forks of empirically calibrated domain callers or aligners.

### Version 0.4 (7 December 2026)

- Adopts the inspectable, copy-pasteable microtool model (`shadcn/ui` for
  bioinformatics) for core microtools, dual-licensed `MIT OR Apache-2.0` under a
  curated maintainer group, while keeping explicit rights boundaries for
  optional private models/extensions.
- Adds the copied-source provenance header requirement in Article 11.
- Sharpens Article 10's self-containment threshold: default to zero shipped-core
  dependencies and consider exceptions only when clean replication exceeds a few
  days of work or involves specialized/high-risk machinery.
- Positions local compilation as the primary path for compiled recipes in
  Article 13, with a hosted builder strictly optional later, and adds
  inspectable source to tool pages.
- Updates Adoption notes to match the actual workspace (`crates/seqio`, `web/`)
  and set `seq-stats` as the first end-to-end scientific microtool.

### Version 0.3 (27 October 2026)

- Broadens purpose beyond a single domain or classifier while keeping initial
  implementation narrow.
- Preserves strong self-containment with evidence-based dependency exceptions.
- Replaces universal byte identity with explicit exact/equivalent profiles and
  separates provenance from result equality.
- Clarifies user-selected cloud execution and development-data privacy.
- Allows streaming, fusion, cohort operations, and externally declared
  preprocessing history.
- Separates reference compatibility from scientifically revised variants.
- Makes model support, benchmarks, and interface coverage measured contracts.
- Establishes human scientific authority, controlled contributions, and explicit
  distribution rights.
- Makes composition over configuration explicit, separates logical microtools
  from deployment boundaries, and defines compiled recipes and the evidence
  catalog.
