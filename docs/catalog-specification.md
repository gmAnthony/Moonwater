# Project Moonwater Catalog
## Product and implementation specification

Version 0.2 | 7 December 2026 | Project owner: [Anthony Miller](https://github.com/gmAnthony)

Audience: maintainers and coding agents building and extending the catalog
website (`web/`) alongside the Moonwater scientific library (`crates/`).

## 1. Build brief

Build a searchable, versioned catalog of bioinformatics microtools and recipes.
Each tool has an inspectable contract, copy-pasteable source code (where
redistribution is allowed), examples, validation evidence, supported targets,
and downloads. Where a real WASM artifact is available, researchers can run a
small example locally and compare its output with a published expected result.

The product combines Storybook-style component discovery with `shadcn/ui`-style
inspectable, copyable source. It is a scientific-tool catalog with an
interactive workbench, not a UI-component documentation site, marketing landing
page, or hosted analysis service.

A single plain-language project home page at `/` may explain what Moonwater is,
who it is for, and how its execution design works, for readers who are not
systems programmers. It is bound by the same evidence rules as the rest of the
catalog: catalog counts and validation states come from the served snapshot;
every performance number cites a committed benchmark record with its machine,
toolchain, thread settings, and method, and includes results where reference
tools are faster; designs that are not yet accepted are labeled as previews;
explanatory animations are labeled as illustrations, not measurements; and the
page claims no scientific validation and loads no WASM module.

The catalog lives in the same monorepo as the Rust workspace (`web/` alongside
`crates/`), but communicates strictly across an explicit, versioned, immutable
catalog snapshot (`snapshot.json`, `documents.json`, and content-addressed
assets). The frontend must never import Rust source directly or require a model
runner, pipeline compiler, user accounts, or biological datasets to run.

The later vision adds recipe composition and target-specific compiled artifacts
(locally via CLI first, with an optional hosted builder only if justified
later). Design clean extension points now; do not implement an imaginary
compiler or present canned output as an actual build.

## 2. Governing principles and current reality

This specification implements the catalog direction in [Moonwater Constitution
0.4](../CONSTITUTION.md), especially Articles 3, 6, 11, and 13. The constitution
remains authoritative for scientific claims, licensing, and privacy. Essential
rules repeated here:

- Compose scientific responsibilities; configure their parameters.
- Microtools remain independently useful—as copyable source, crates, CLI/WASM
  artifacts, or inside a compiled recipe.
- Core microtools are public, inspectable, copy-pasteable source (`MIT OR
  Apache-2.0`); optional private extensions, models, or restricted datasets
  retain explicit redistribution controls (`allowed`, `restricted`, `unknown`).
- The website displays scientific contracts and evidence; it does not invent
  scientific algorithms, thresholds, tolerances, or approvals.
- A compatible composition is not automatically a scientifically validated
  workflow.
- Small components need not be separate processes or modules at runtime.
- Local analysis does not transmit researcher data. Asset preparation and
  catalog browsing are distinct from analysis.

As of Version 0.2, Phases A and B are implemented against clearly labeled
development fixtures (`dev-2026-10-27`) and the `calibration/` WASM module, and
`crates/seqio` provides shared FASTA/FASTQ plumbing. No released scientific
microtool is published in the catalog yet; `seq-stats` is the first planned
real microtool.

Development fixtures may remain while real tools are onboarded, provided
fictional records are clearly labeled and never marked released, scientifically
validated, or backed by real benchmarks.

## 3. Users and outcomes

Primary users are researchers and research developers in applied bioinformatics.
Some need a ready-made validated recipe; others want one clean, dependency-free
building block to copy into their codebase or drop into an existing Python, R,
command-line, or workflow-engine pipeline.

The website should let a user answer:

1. Does a tool solve my specific problem?
2. Does it accept my data and preserve the scientific meaning I need?
3. What does the exact implementation look like, and what dependencies does it
   have?
4. What evidence supports this exact version on my target?
5. What happens on a small example, including invalid or missing data?
6. How do I copy, install, or download it without adopting the entire ecosystem?

Success is a short path from discovery to an informed adoption decision. Do not
optimize for the appearance of a large catalog, universal green badges, or a
spectacular graph editor.

## 4. Scope and delivery phases

| Phase | Deliverable | Explicit exclusions |
| --- | --- | --- |
| A: catalog MVP | Search, filters, versioned tool pages, contract display, source viewer/copy, evidence viewer, examples, available downloads, curated recipe descriptions | Live scientific execution, arbitrary uploads, accounts, compiler |
| B: WASM workbench | Real worker-based execution of approved artifacts on supplied fixtures; cancellation; expected/observed comparison | Server-side analysis, arbitrary WASM URLs, private-data uploads |
| C: recipe composer | Connect compatible tools, configure parameters, validate structure, import/export recipe JSON | Scientific certification of arbitrary recipes; real builds without a toolchain/service |
| D: compiled downloads | Local CLI recipe compilation first; optional isolated build service later with job states, manifests, artifact verification, and downloads | Writing a general compiler or silently substituting a mock build |

Phases A and B form the first useful product. C and D are later work, not
prerequisites for onboarding real microtools.

## 5. Information architecture and navigation

Routes:

| Route | Content |
| --- | --- |
| `/` | Project home page: purpose, audiences, execution design, measured results with conditions, links into the catalog (see §1) |
| `/tools` | Searchable tool catalog |
| `/tools/:toolId/versions/:version` | Version-specific tool page |
| `/tools/:toolId` | Resolve to an explicitly displayed default version; preserve an immutable version link |
| `/recipes` | Curated recipe catalog |
| `/recipes/:recipeId/versions/:version` | Pinned recipe, steps, evidence, and available artifacts |
| `/about/validation` | Definitions of evidence levels and what each badge does and does not mean |
| `/about/privacy` | Exact browsing, preparation, execution, persistence, and download behavior |
| `/compose` | Phase C only |
| `/builds/:buildId` | Phase D only |

Use a left navigation/catalog pane, central documentation/workbench, and a
compact version/action area. Tool tabs: **Overview**, **Contract**, **Source**,
**Examples**, **Validation**, **Benchmarks**, **Downloads**. Preserve selected
tab and catalog filters in shareable URLs. Never put user data or sensitive
configuration in URLs.

Search covers name, summary, tags, domain, operation kind, and input/output type
names. Filters include domain, kind, maturity, real demo availability, and
artifact target. Stable sorting defaults to relevance for a query and name
otherwise. Distinguish no matches from an empty or failed catalog. Clear filters
in one action.

## 6. Visual and interaction direction

Use a restrained scientific developer-tool aesthetic: light neutral surfaces,
navy text, teal accents, readable tables, and modest borders. Typography and
spacing should support dense evidence without making the page feel like a raw
JSON viewer. Use a monospace font for identifiers, commands, hashes, and code
only.

The primary page action should reflect actual capability: Run example when
executable, Download when an artifact exists, Copy source when source is
available without a runnable artifact, otherwise Read contract. Do not show
active controls for future features. A planned item may be visible with a clear
status and no fake action.

Prefer progressive disclosure: plain-language purpose first; contract details,
source code, evidence tables, and raw metadata afterward. Validation states use
words and icons as well as color. Provide keyboard navigation, visible focus,
accessible form labels, semantic tables, responsive layouts, and screen-reader
announcements for running/completed/failed jobs. On narrow screens, collapse
navigation and stack input/output panels. A canvas must never be the only way to
edit a recipe.

## 7. Tool page requirements

### Overview

Display the tool's name, immutable version, one-sentence purpose, maturity,
domain, dependency summary (e.g., `0 shipped-core dependencies`), and
input-to-output summary. Include when to use it, when not to use it, important
assumptions, references, and known limitations. Show version-specific evidence
rather than evidence silently carried from another release.

### Contract

Show named input/output ports, type identifiers and schema versions, required
metadata, units, coordinate conventions where applicable, null/missingness
behavior, sorting/index requirements, analytical time and space complexity
(with named variables such as input bytes `B`, record count `R`, and max record
size `L_max`, kept strictly separate from measured benchmarks), and errors.
Separate scientific parameters from execution settings. Defaults must be visible
and exportable.

Render parameter controls only from supported declarative schema constructs. For
the MVP support enums, booleans, bounded numbers/integers, and bounded strings;
explicitly mark unsupported nested constructs instead of guessing a form.
Additional custom controls require reviewed site code. The scientific contract,
not a UI widget, determines permitted values.

### Source

For tools whose source files have `redistribution: 'allowed'`, display the exact
versioned implementation source file(s), dependency inventory, license, and a
one-click **Copy source** action (plus optional companion conformance test
snippet where published). Show a clear provenance note stating that upstream
Moonwater conformance evidence applies only to the unmodified version. Tools
with restricted or unpublished source display a clear unavailable notice rather
than omitting the boundary silently.

### Examples

Each example identifies its fixture, fixture license/provenance, input size,
resolved configuration, expected output, and whether it is executable or a
recorded example. Provide a small readable table or structured preview plus
downloadable fixture files where permitted. Allow reset to the original example.

### Validation

Display test suites and individual cases with reference/version, input digest,
configuration digest, expected artifact digest, numerical comparison policy,
target/build identity, run time/date, outcome, and known divergences. Let users
inspect mismatch locations and bounded summaries rather than loading enormous
diffs into the DOM.

### Benchmarks

Show workload, input size, machine/target, thread settings, build settings,
measurement method, repetitions, and variability. Missing benchmarks say Not
measured. Development placeholders say Illustrative data. A browser stopwatch
result is not a comparable published benchmark.

Measured records may carry a numeric `metrics` object (integers only; `target` native or
wasm, `case`, `inputBytes`, `inputRecords`, `medianNanoseconds`, `iqrNanoseconds`,
optional `throughputBytesPerSecond`, `peakMemoryBytes`, `peakMemoryKind` rss or
wasm-linear-memory, `artifactBytes`, `runs`), written by
`benchmarks/run_benchmarks.py`. Records with metrics render as one comparison
table (workload, input, median time with IQR, throughput, peak memory) with the
shared setup stated once and the full method in a collapsed "How this was
measured" section. Throughput is omitted for tools that read only a fixed
prefix of their input (for example seq-detect), because bytes per second is not
meaningful there. Records without metrics keep the field-by-field layout. No
benchmark chart until there are enough measured points to show a trend.

### Downloads

List only artifacts actually available for that tool version: target
OS/architecture or WASM environment, interface/ABI, size, hash, usage/license
status, and verification instructions. Include tested installation examples only
where supplied by the publisher. Never invent pip, Cargo, R, or npm package
names. Missing permission metadata disables public distribution until reviewed.

## 8. Evidence semantics: no ambiguous green check

Keep independent dimensions separate:

| Dimension | Possible states |
| --- | --- |
| Tool maturity | planned, experimental, released, deprecated |
| Evidence provenance | illustrative, publisher-recorded, browser-observed |
| Component conformance | not-tested, passed, failed, passed-with-documented-divergences |
| Composition contracts | not-checked, compatible, incompatible, unknown |
| Compiled/reference equivalence | not-tested, passed, failed |
| Whole-workflow scientific validation | not-provided, provided-with-scope |

Do not collapse these into a single Validated badge. Passing goldens means
agreement on the specified cases, not proof of universal correctness or clinical
suitability. A structurally valid custom recipe defaults to scientific
validation `not-provided`.

An evidence record applies only to the exact declared subject: tool/recipe
version, configuration, artifact, target, and suite. Incompatible or missing
identity fields make the evidence inapplicable, not passed. Deprecated releases
retain their historical records with a visible warning.

Changing a demo parameter or input removes the original golden comparison unless
a published example exists matching **both** the exact input digest
(`input.sha256`) and the resolved configuration (with an unambiguous expected
output and comparison policy). The UI can show execution results without
claiming a match. Do not silently recompute an expected result using the same
implementation being tested.

## 9. Catalog boundary and data model

Use a versioned, immutable catalog snapshot sealed from per-tool manifests and
verified build artifacts. The site consumes sealed metadata and assets behind
`CatalogProvider`; it never imports Rust crates directly. Extensions require
schema-version handling; unknown versions fail clearly.

```ts
type Digest = string; // lowercase SHA-256 hex; runtime validation required
type Ref = { id: string; version: string };
type Asset = {
  path: string; // trusted catalog-relative asset path; no arbitrary remote URL
  sha256: Digest;
  bytes: number;
  mediaType: string;
  redistribution: 'allowed' | 'restricted' | 'unknown';
  licenseRef?: string;
};
type Port = {
  name: string;
  type: Ref;
  required: boolean;
  semanticContractRef: string;
};
type ToolVersion = {
  ref: Ref;
  name: string;
  summary: string;
  domain: string;
  kind: 'reader' | 'transform' | 'reducer' | 'model' | 'writer';
  maturity: 'planned' | 'experimental' | 'released' | 'deprecated';
  tags: string[];
  inputs: Port[];
  outputs: Port[];
  documentationRef: string;
  configSchemaRef: string;
  resolvedDefaults: Record<string, unknown>;
  sourceFiles?: Asset[]; // optional copy-pasteable source assets (redistribution-checked)
  exampleIds: string[];
  evidenceIds: string[];
  benchmarkIds: string[];
  artifactIds: string[];
};
type Artifact = {
  id: string;
  subject: Ref;
  target: string;
  interface: string;
  asset: Asset;
  buildManifestRef: string;
  demoAdapterId?: string;
};
type Example = {
  id: string;
  subject: Ref;
  label: string;
  input: Asset;
  config: Record<string, unknown>;
  fixtureProvenanceRef: string;
  expected?: Asset;
  comparisonPolicyRef?: string;
  executableArtifactId?: string;
};
type Evidence = {
  id: string;
  subject: Ref;
  artifactSha256?: Digest;
  configSha256: Digest;
  fixtureSha256: Digest;
  expectedSha256: Digest;
  reference: { name: string; version: string; commandRef: string };
  target: string;
  suite: Ref;
  comparisonPolicyRef: string;
  observedAt: string;
  outcome: 'passed' | 'failed' | 'passed-with-documented-divergences';
  provenance: 'illustrative' | 'publisher-recorded';
  details: Asset;
};
type CatalogSnapshot = {
  schemaVersion: '1';
  snapshotId: string;
  publishedAt: string;
  tools: ToolVersion[];
  artifacts: Artifact[];
  examples: Example[];
  evidence: Evidence[];
};
```

Referenced schemas, documentation, suites, manifests, benchmarks, and comparison
policies are separate versioned documents. Validate referential integrity during
sealing and site build: missing references, duplicate IDs, malformed hashes,
invalid defaults, undeclared targets, disallowed paths, or evidence attached to
the wrong version must fail the publishing build. Keep registry loading behind
`CatalogProvider`; do not spread fetch logic through page components.

Use a frozen snapshot ID across one page session and demo. A new catalog
deployment must not silently swap a running demo's module or expectations.
Distinguish integrity against a trusted manifest from publisher authenticity;
hashing a file alone does not establish trust in its author.

## 10. WASM workbench execution contract

Execution uses a dedicated worker and a reviewed, versioned adapter dispatched
by `artifact.demoAdapterId` for each supported ABI family. Do not assume every
WASM tool exports the same function or uses a fixed static arena. The adapter
handles encoding, allocations, ownership, outputs, and cleanup; scientific
behavior stays in the actual tool.

Initial single-input adapter shape (used by `calibration-abi-v1` and single-port
v1 tools):

```ts
interface DemoAdapter {
  id: string;
  supportedAbi: string;
  prepare(moduleBytes: ArrayBuffer): Promise<void>;
  execute(inputBytes: ArrayBuffer, config: unknown): Promise<{
    outputBytes: ArrayBuffer;
    preview: unknown;
    warnings: string[];
  }>;
  dispose(): void;
}
```

When multi-input or multi-output tools (such as paired-end FASTQ or FASTA + BED)
are introduced, extend the adapter contract to named port maps
(`inputs: Record<string, ArrayBuffer>`, `outputs: Record<string, ArrayBuffer>`)
and dynamic/streaming buffers rather than forcing multi-port tools into a single
fixed-size arena. Adapter-specific buffer ceilings (such as `calibration-abi-v1`'s
64 KiB arena) belong inside that adapter, not as a global ceiling for all
modules.

This interface belongs to the website. It adapts to the library's approved ABI
rather than dictating it. There is no JS reimplementation of a scientific
transform as a substitute for missing WASM.

### Lifecycle

1. User selects an example and artifact with a compatible adapter.
2. Preparation fetches all required module, fixture, expected-output, and
   support assets from the trusted snapshot. Verify hashes and size limits
   before execution.
3. Create the worker for the selected adapter and transfer prepared buffers.
   Validate resolved configuration before invoking the adapter.
4. Execute without network access. Keep the page responsive and provide Cancel.
5. Render bounded output and, only when applicable, the expected/observed
   comparison.
6. Dispose of instance resources; reset or terminate the worker when needed. Each
   new run gets a new run ID; ignore late results from canceled or replaced
   runs.

States: `unavailable`, `idle`, `preparing`, `ready`, `running`, `comparing`,
`completed`, `canceled`, `timed-out`, `failed`. Preparation failure differs from
a scientific input error, a WASM trap, and a mismatch. Never show all as Invalid
input.

Cancel must terminate an unresponsive worker; a synchronous WASM loop may not
process a cancellation message. Memory limits need declared module limits and
resource checks, not just a UI label. A worker is not a general security
sandbox. Only reviewed, catalog-approved modules and adapters may execute.

Provisional browser-demo limits: 5 MiB input, 50 MiB module/assets per example,
30-second execution timeout, and 1 MiB rendered/export-preview budget. Make
these configurable site policy limits, independent of scientific parameters.
Truncate previews visibly; do not silently truncate scientific outputs. Tools
exceeding the browser budget remain discoverable without a runnable demo. Do not
claim a hard total browser-memory cap that the application cannot enforce.

## 11. Comparison policies

The site consumes a publisher-approved comparison policy, never selects a
tolerance merely to obtain a green result. Phase B begins with canonical exact
comparisons (`raw-bytes`, `canonical-json`). Add numerical comparison only with
an explicit schema and tested implementation.

Policies distinguish raw-byte equality, canonical structured equality, and
numerical equivalence. For numeric comparison specify absolute/relative bounds,
units, missingness/NaN/infinity handling, element alignment, and
categorical-decision requirements. Display which policy was applied. Unknown
policy versions mean comparison unavailable, not successful.

Expected outputs and live observations are separate objects. Exporting a browser
run report must include artifact/config/fixture identities, browser-observed
provenance, comparison status, and limitations. It must not overwrite publisher
evidence.

## 12. Privacy, content, and deployment boundaries

The initial workbench supports preloaded fixtures only. Do not add a
patient-file uploader as an incidental convenience. User-provided local files
are a later capability requiring a separate privacy review and tested execution
boundary.

Do not include third-party analytics, session recording, remote fonts, or error
reporting that captures inputs/configurations/output. A catalog page may fetch
public content during preparation, but the execution environment must not
perform network requests. Enforce the worker's network policy at deployment with
appropriate response headers/CSP (`web/deploy-headers.txt`) and approved
imports, and verify it with browser tests. Merely promising not to call `fetch`
is insufficient.

Do not persist run inputs, outputs, or sensitive configuration by default. Avoid
URL query strings and application logs for them. Local browser export is an
explicit user action. Full offline site installation/service-worker support is
optional later; offline execution after preparation is the initial requirement.

Render registry documentation as sanitized text/Markdown with a restricted
feature set. Do not execute registry-supplied HTML, MDX, JavaScript, or
arbitrary adapter source. Reject path traversal, unsupported URL schemes, and
external asset origins unless explicitly approved. Restrict public content to
assets whose publishing rights are known.

## 13. Recipe composer: later, but designed now

Start with an ordered-step editor for linear recipes, using named ports and
stable node IDs in the data model. A graph view can be added later. Phase C
explicitly rejects branching/cycles that the implemented editor cannot handle;
it must not flatten or reinterpret them silently.

A step references an exact tool version and resolved scientific configuration.
Edges reference output and input port names. Compatibility checks include
schema/version and declared domain properties; if compatibility cannot be
established, report Unknown with a reason. A matching type name alone is
insufficient. Suggest explicit conversion tools instead of silently coercing
data.

A useful initial flow is select a starting tool, inspect compatible next inputs,
add a step, set parameters, inspect the recipe, then export/import versioned
JSON. Recipe drafts may be stored locally only with the user's choice; sharing
never embeds private values automatically. Provide a human-readable summary
alongside the graph or step list.

The composer exports a recipe even when compilation is unavailable. Show
Download recipe as distinct from Download compiled pipeline. Show remote build
capability only when a real supported service is configured. It must be possible
to use the catalog without the composer.

## 14. Compilation and build-service boundary: future integration

Because core Moonwater microtools are public, self-contained Rust source,
**local compilation** (e.g., exporting a `recipe.json` and building it offline
with Cargo or a local Moonwater CLI) is the default Phase D path.

An optional hosted build service may be integrated later only if concrete demand
and security budgets justify it. If added, the website never implements the Rust
compiler or infers optimization rules; a separate service accepts a validated
recipe, supported target, execution profile, and permitted model/asset
references, validates contracts, compiles, runs applicable checks, and returns a
manifest plus artifacts.

Suggested service operations if a hosted builder is built later:

- Submit a build request with an idempotency key.
- Retrieve job state: `queued`, `validating`, `compiling`, `checking`, `ready`,
  `failed`, `canceled`.
- Request cancellation with explicit acknowledgement semantics.
- Retrieve verified manifests and authorized artifacts for a ready job.

Requests are structured data, never arbitrary code, compiler flags, shell
commands, or dependency URLs. Do not send research data. Disclose submitted
fields and keep private weights/assets local by default.

## 15. Implementation defaults

The catalog is a React/TypeScript static site built with Vite in `web/`,
consuming sealed snapshots produced by `scripts/seal-catalog.mjs`. Website
dependencies are tracked separately from the zero-dependency Rust core, and stay
minimal—no graph library, state framework, database, authentication system, or
query library before a phase needs it.

Code boundaries in `web/src/`: catalog schema/provider/validator (`catalog/`),
tool/recipe/about pages (`pages/`), reusable UI and Markdown rendering
(`components/`), worker protocol/adapters/comparison (`workbench/`), and
unconfigured future boundaries (`future/`). Separate development fixtures from
production snapshots; build checks must reject `released` maturity or claimed
scientific validation in `dev-*` snapshots.

As real microtools are added under `crates/`, move tool metadata, docs,
schemas, and fixture declarations into per-tool manifests so `seal-catalog.mjs`
ingests and seals them automatically rather than hardcoding every record inline.

## 16. Development fixture plan

The test catalog (`web/e2e/fixture-public/`, served only by the Playwright
build) includes clearly labeled records exercising the cases below. Since
ADR-0003 the shipped catalog (`web/public/catalog/`) contains only real
Moonwater tools and recipes, with empty states where a section has nothing yet.

- A planned tool with no downloads or evidence.
- An experimental tool with publisher-style illustrative evidence and no
  runnable artifact.
- A runnable calibration tool with exact-match, deliberate-mismatch,
  unimplemented-policy, input-rejection, trap, cancel, and timeout examples.
- A deprecated version with its own historical evidence and an
  unknown-redistribution artifact.
- A recorded recipe with compatible ports and `not-provided` scientific
  validation.

Do not manufacture historical benchmark values, institution endorsements,
research claims, or fake release hashes.

## 17. Acceptance criteria and meaningful tests

| Area | Required acceptance evidence |
| --- | --- |
| Catalog | Search/filter results are correct; URLs restore state; empty/error cases work |
| Registry validation | Reject unknown schema versions, bad hashes, missing refs, duplicate IDs, invalid defaults, unsafe paths, and mismatched evidence subjects |
| Versioning | Old-version routes remain pinned; changing catalog snapshots cannot alter an in-flight run |
| Truthful states | Planned/mock/unavailable data never appears as a real released tool, passing scientific validation, or completed build |
| Source view | Published source matches sealed SHA-256; copy action works; restricted/missing source is never leaked or fabricated |
| Evidence | Show exact scope/reference/target; deliberate mismatches are visible; parameter edits invalidate unmatched golden comparison (requiring both `input.sha256` and resolved `config` to match) |
| Worker | Real WASM executes off main thread via the artifact's declared adapter; cancel/timeout terminate it; stale run responses are ignored |
| Integrity | Altering fixture or module bytes causes preparation failure before execution |
| Privacy | Browser tests observe no analysis-time requests; no input/output in telemetry, URLs, or persistence |
| Limits | Oversized inputs/assets rejected; previews visibly bounded; UI remains responsive |
| Downloads | Version/target/size/hash/rights match actual artifacts; unavailable items have no fake download |
| Accessibility | Core flow works by keyboard, focus survives state transitions, result/error status is announced |
| Composer (C) | Round-trip recipe import/export; unsupported graphs rejected; no implicit coercion |
| Builder (D) | Local build reproducibility; if remote builder exists, real status transitions, failure/cancel paths, verified manifests |

Use browser integration tests for execution, cancellation, network behavior, and
downloads. Unit tests alone cannot establish those properties. Test at least one
supported browser end to end and publish the actual tested-browser matrix.

## 18. Work packages and stop conditions

1. **Schema and fixtures** *(done for dev snapshot)*: snapshot validation and
   truthful development records.
2. **Catalog and tool pages** *(done for MVP; add `Source` tab next)*: routes,
   navigation, contracts, source viewer/copy, evidence, and downloads.
3. **Workbench infrastructure** *(done for `calibration-abi-v1`; generalize
   adapter dispatch next)*: worker execution, cancellation, integrity checks,
   and network tests.
4. **Evidence comparison** *(done for exact policies; add numerical policy when
   first floating-point tool requires it)*: exact/numerical policies, clear
   mismatch presentation, and input+config parameter invalidation.
5. **Real tool integration** *(next milestone — `seq-stats`)*: ingest per-tool
   manifests, real WASM artifacts, copyable source assets, and
   publisher-recorded differential evidence.
6. **Composer (Phase C)**: begin only after real microtool contracts and user
   interaction are stable.
7. **Compiled recipes (Phase D)**: start with local CLI compilation; consider a
   remote builder only after real demand and operating limits exist.

Agents may make reversible UI and code-organization choices inside this
specification. Escalate scientific semantics, new numerical tolerance policies,
unclear redistribution rights, user-data collection, dependency exceptions
affecting the core, or any relaxation of privacy guarantees.
