/**
 * Static copy for the home page. Every number here is either a design
 * constant (labelled as such) or a measurement copied from a committed
 * benchmark record; `content.test.ts` re-reads that record so the page cannot
 * drift from it. Status labels follow the decision records: anything not yet
 * accepted is shown as a preview, never as shipped.
 */

export type StatusKind = 'shipped' | 'preview';

export type EvidenceLink = { label: string; to?: string; href?: string };

export type Technique = {
  id: string;
  short: string;
  title: string;
  idea: string;
  analogy: string;
  benefits: string[];
  /** Short paragraphs; text inside backticks renders as code. */
  technical: string[];
  limits: string[];
  status: { kind: StatusKind; label: string };
  evidence: EvidenceLink[];
};

const decision = (slug: string) => `/about/decisions/${slug}`;

export const TECHNIQUES: readonly Technique[] = [
  {
    id: 'streaming',
    short: 'Stream, don’t load',
    title: 'Read the file page by page',
    idea: 'Most tools never hold a whole file in memory. They read a little, process it, write the result, and move on.',
    analogy:
      'Think of proofreading a book one page at a time instead of photocopying the entire book before you begin. You need one page of desk space, however long the book is.',
    benefits: [
      'Memory use depends on the longest single record, not on the size of the file.',
      'Files larger than your computer’s memory, or a browser tab’s allowance, can still be processed.',
    ],
    technical: [
      'Readers and writers are incremental (`BufRead` → `Write`). Each tool publishes a memory class: constant (streaming), proportional to a target set such as a gene panel, or needing a full reference or sort.',
      'Design budget for the constant class: about 128 KiB of buffers plus the largest single record.',
    ],
    limits: [
      'Some jobs, such as sorting or comparing two whole files, must hold data. Those tools say so in their contract and stop with a clear error at a declared limit instead of quietly degrading.',
    ],
    status: { kind: 'shipped', label: 'Shipped · command line and browser' },
    evidence: [
      { label: 'ADR-0013 streaming ABI', to: decision('0013-streaming-wasm-abi-and-environment-aware-execution') },
      { label: 'ADR-0016 data-flow profiles', to: decision('0016-placement-aware-recipe-execution-and-dataflow-profiles') },
    ],
  },
  {
    id: 'backpressure',
    short: 'Small shelves between steps',
    title: 'Steps hand off through small, fixed shelves',
    idea: 'When several tools run as a recipe, each hands data to the next through a small shelf with a fixed number of slots. Nothing is written to temporary files in between.',
    analogy:
      'Picture a kitchen pass-through. When the shelf is full the cook pauses until the server takes a plate, so plates never pile up on the floor. Empty plates go back to be reused instead of new ones being bought.',
    benefits: [
      'Steps run at the same time, so a three-step recipe does not wait for step one to finish the whole file.',
      'Memory stays fixed even when one step is much slower than the others. A fast step simply waits; this is called backpressure.',
      'No intermediate files: less disk traffic and nothing left behind.',
    ],
    technical: [
      'Each edge is a bounded, blocking queue of recycled byte chunks. Design default: 16 slots × 64 KiB = 1 MiB in flight per edge. The planner resizes it by position: 32 KiB × 32 after filters, 128 KiB × 16 after steps that expand data, 64 KiB × 64 for heavy fan-out.',
      'CI checks that streamed output is byte-for-byte identical to running the steps one after another, including with tiny two-slot, 64-byte pipes and deliberately stalled consumers.',
    ],
    limits: [
      'This applies to the native `moonwater run-recipe`. In WebAssembly the steps run one after another in memory and give the same result.',
    ],
    status: { kind: 'shipped', label: 'Shipped · command line' },
    evidence: [{ label: 'ADR-0005 bounded pipes and backpressure', to: decision('0005-bounded-edge-pipes-and-backpressure') }],
  },
  {
    id: 'fanout',
    short: 'Read once, share with many',
    title: 'One pass feeds several tools at once',
    idea: 'When several summaries need the same filtered reads, the file is read, unpacked and filtered once, and every consumer sees the same stream.',
    analogy:
      'Rather than three people each reading the same long report aloud from the start, one person reads it once while three listeners take notes at the same time.',
    benefits: [
      'Avoids reading, decompressing and filtering the same file three times.',
      'Consumers share the same chunks rather than each receiving a copy.',
    ],
    technical: [
      'Chunks are reference-counted and shared across K consumers with no per-consumer copy. Shared memory is about 1 MiB while consumers keep pace, and bounded by K × 16 × 64 KiB if one lags.',
      'Example: the `fastq-qc-bundle` recipe filters reads once, then feeds read statistics, quality summary and k-mer counting together.',
    ],
    limits: [
      'A slow consumer can hold back faster siblings, which is why heavy fan-outs get deeper queues. In the browser, branches run one after another with identical output.',
    ],
    status: { kind: 'shipped', label: 'Shipped · command line' },
    evidence: [{ label: 'ADR-0009 single-pass fan-out', to: decision('0009-single-pass-fanout-recipes') }],
  },
  {
    id: 'waves',
    short: 'Small first, then stream',
    title: 'Build the short list, then stream the long file past it',
    idea: 'Recipes with several inputs run in waves. Small lookup inputs, such as a gene-panel BED file, are prepared first. The large file, such as a BAM of aligned reads, then streams past without ever waiting in a buffer.',
    analogy:
      'Before checking passengers against a guest list, you finish printing the short guest list. Then the long train rolls through the checkpoint without having to park while you print.',
    benefits: [
      'Large inputs are never read early into a waiting area, which keeps memory use bounded.',
      'The plan is computed from the recipe’s structure before any data is read.',
    ],
    technical: [
      'Edges into a step that must build an index (BED targets, VCF sites, reference, model) are cut-points (`StageCut`). Large probe streams then flow over bounded pipes (`StreamEdge`). With an explicit `--threads N`, threads are shared between concurrent steps by expected cost.',
      'Properties of the wave planner, such as every cut-point being ready before its consumers start, are proven for the specification in Lean 4. Execution must match the sequential reference byte for byte.',
    ],
    limits: [
      'Prepared inputs are held in memory, or optionally on disk in the browser, until consumed. The Recipe Composer’s “Simulate flow” view shows this plan for any recipe; it is a structural preview, not a measurement.',
    ],
    status: { kind: 'shipped', label: 'Shipped · command line and browser' },
    evidence: [
      { label: 'ADR-0016 placement-aware waves', to: decision('0016-placement-aware-recipe-execution-and-dataflow-profiles') },
      { label: 'Formal proofs', to: '/about/validation/formal' },
    ],
  },
  {
    id: 'parallel',
    short: 'More hands, same answer',
    title: 'Parallel helpers that cannot change the result',
    idea: 'Work is split into batches and handed to several helpers (threads). Results are combined in a fixed way, so the output is identical whether you use one helper or eight.',
    analogy:
      'Four cashiers each count a stack of ballots and the totals are added at the end. When the job is editing rather than counting, chapters are edited in parallel but the book is always reassembled in page order.',
    benefits: [
      'Faster on multi-core machines for tools where the work, rather than reading the file, is the bottleneck.',
      'Thread count is an execution setting, never a scientific one. Changing it cannot change your numbers, and receipts stay identical.',
      'BAM and BCF files are made of independently compressed blocks (at most 65,280 bytes each), so several blocks can be unpacked at once and lined up again in order.',
    ],
    technical: [
      'Two patterns, built only on the Rust standard library: parallel tallies merged with overflow-checked addition, and order-preserving transforms with a reorder buffer. Batches are about 256 KiB.',
      'The command line defaults to `--threads auto` (the machine’s available cores; inputs under 128 KiB stay single-threaded). WebAssembly always uses one thread, and the library default is one.',
      'CI checks byte-identical output and errors for 1, 2, 4 and 8 threads and WebAssembly. The merge and block-ordering rules are proven for the specification in Lean 4.',
    ],
    limits: [
      'Parsing stays single-threaded, so speedups level off, and memory grows with each thread. Some tools gain nothing; in the v1.7.0 benchmark record, BAM statistics took the same time with one thread or four.',
    ],
    status: { kind: 'shipped', label: 'Shipped · command line' },
    evidence: [
      { label: 'ADR-0006 deterministic parallelism', to: decision('0006-deterministic-intra-tool-parallelism') },
      { label: 'ADR-0017 parallel BGZF and indexing', to: decision('0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing') },
    ],
  },
  {
    id: 'index',
    short: 'Jump to the region',
    title: 'Use the index to skip what you do not need',
    idea: 'Sorted genomics files usually come with an index. Moonwater reads those indexes directly, so a question about one gene reads only the part of the file that covers it.',
    analogy:
      'You use a book’s index to open straight to page 412 instead of reading from page one. For the three-gigabyte human reference, that means loading one chromosome, or a small window, at a time.',
    benefits: [
      'Region queries touch only the bytes they need, on disk or from a file opened in the browser.',
      'Whole-genome references fit in modest memory because only the current window is loaded.',
    ],
    technical: [
      'Pure-Rust readers for `.fai`, `.bai`, `.tbi` and `.csi` indexes seek with BGZF virtual offsets. In the browser, `File.slice()` reads just those byte ranges from your local disk.',
      'Design budget: VCF normalization keeps a window cache of about 64 KiB against an indexed reference. Region results are checked against samtools 1.19.2 and tabix 1.19.',
    ],
    limits: ['CRAM is not supported, and Moonwater does not sort files or build BAM indexes; samtools remains the tool for that.'],
    status: { kind: 'shipped', label: 'Shipped · command line and browser' },
    evidence: [
      { label: 'ADR-0017 indexing', to: decision('0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing') },
      { label: 'ADR-0020 memory hardening', to: decision('0020-streaming-memory-hardening-and-opfs-sinks') },
    ],
  },
  {
    id: 'browser',
    short: 'Sliced, sealed, offline',
    title: 'In the browser: fed in slices, sealed off from the network',
    idea: 'In a browser tab, your file is read from your own disk in slices and pushed through a sandboxed WebAssembly module. The module has no way to reach the network, so the data never leaves your computer.',
    analogy:
      'Instead of pouring a lake into a bucket that would overflow, you feed it cup by cup through a sealed filter that has no pipe to the outside.',
    benefits: [
      'Large local files can be analysed without uploading them anywhere and without accounts.',
      'Results can stream straight to a file on disk instead of piling up in the tab’s memory.',
    ],
    technical: [
      'Streaming modules use the `moonwater-stream-v1` interface: begin, push a chunk, finish. Chunk size is picked from the device’s memory, and CI checks that chunks from 1 byte up to 64 KiB give identical results.',
      'Every module declares zero imports, so it has no access to the network, files or clock beyond the bytes the page hands it. Optional disk output and crash-resumable checkpoints use the browser’s private file storage (OPFS) with fingerprint-checked resume. Both are off by default; otherwise nothing is stored.',
    ],
    limits: [
      'Not every tool streams in the browser; on this site, tools that do not are limited to 5 MiB inputs. Only desktop Chrome is tested end to end.',
    ],
    status: { kind: 'shipped', label: 'Shipped · browser' },
    evidence: [
      { label: 'ADR-0013 streaming WebAssembly', to: decision('0013-streaming-wasm-abi-and-environment-aware-execution') },
      { label: 'ADR-0020 disk output and checkpoints', to: decision('0020-streaming-memory-hardening-and-opfs-sinks') },
      { label: 'Privacy', to: '/about/privacy' },
    ],
  },
  {
    id: 'compiled',
    short: 'Compile the recipe',
    title: 'Turn a recipe into one small program',
    idea: 'A recipe can be compiled on your own machine into a single standalone program for the command line, a server, or the browser, containing only the tools that recipe uses.',
    analogy:
      'Instead of shipping a full toolbox with a page of instructions, you build one custom gadget that does exactly that job. An optional preview goes further: rather than every station unwrapping, inspecting and re-wrapping the same parcel, all the inspectors look at it once while it is open.',
    benefits: [
      'A much smaller artifact than the full command-line tool, built offline and pinned to exact tool versions.',
      'Output is checked against the normal, uncompiled execution.',
    ],
    technical: [
      '`moonwater compile-recipe` writes an inspectable Cargo workspace and builds native, `wasm32-wasip1` or zero-import browser WebAssembly. A manifest records which joints stream and which are cut-points, and `--verify-input` compares the result with the reference execution.',
      'Fusion (`--fuse`) is an opt-in preview, proposed in ADR-0025 and awaiting maintainer review. It shares one BAM decode between several consumers and passes parsed VCF records between steps without re-writing and re-reading text. It is not the default and not yet used for browser streaming.',
    ],
    limits: [
      'Compilation takes seconds to minutes, and a compiled program is not automatically faster. On the smaller benchmark input, the compiled native program was slightly slower than the unfused recipe.',
    ],
    status: { kind: 'shipped', label: 'Compiled recipes shipped · fusion is a preview' },
    evidence: [
      { label: 'ADR-0022 compiled recipes', to: decision('0022-v1-6-local-compiled-recipes-and-offline-mcp-server') },
      { label: 'ADR-0025 fusion (proposed)', to: decision('0025-phase-e-bioinformatics-fusion-compiler') },
    ],
  },
];

export const BENCHMARK_RECORD_PATH = 'benchmarks/results/v1.7.0-cohort-and-compiled-standard.md';
export const QUICK_BENCHMARK_RECORD_PATH = 'benchmarks/results/v1.7.0-cohort-and-compiled-quick.md';
export const ECOSYSTEM_COMPARISON_PATH = 'docs/ecosystem-comparison.md';

/** Headline machine-checked theorems; `content.test.ts` keeps this equal to the formal-proof registry. */
export const FORMAL_THEOREM_COUNT = 40;

/** Reference tools named in the differential suites (docs/differential-characterization.md). */
export const DIFFERENTIAL_REFERENCES = ['seqkit', 'bedtools', 'bcftools', 'samtools', 'tabix', 'bgzip'] as const;

export const BENCHMARK_CONDITIONS: Array<[string, string]> = [
  ['Machine', 'Intel Xeon Platinum 8581C, 4 logical CPUs, 15.6 GiB RAM, Linux x86_64'],
  ['Toolchain', 'rustc 1.97.0; samtools 1.19.2; bcftools 1.19'],
  ['Method', '“standard” preset: 2 warm-up runs, then the median of 7, with interquartile range (IQR)'],
  ['Recorded', '20 December 2026, at release v1.7.0'],
];

export type Timing = { sourceLabel: string; medianMs: string; iqrMs: string };

export type ComparisonRow = {
  task: string;
  detail: string;
  inputMB: string;
  reference: string;
  moonwater1: Timing;
  moonwater4: Timing;
  reference1: Timing;
  reference4: Timing;
};

export const COMPARISON_ROWS: readonly ComparisonRow[] = [
  {
    task: 'VCF → BCF',
    detail: '4-sample VCF 4.2 to BCF 2.2',
    inputMB: '1.39',
    reference: 'bcftools',
    moonwater1: { sourceLabel: 'vcf-to-bcf (1T, 4-sample VCFv4.2 -> BCFv2.2)', medianMs: '55.54', iqrMs: '0.40' },
    moonwater4: { sourceLabel: 'vcf-to-bcf (auto/4T, 4-sample VCFv4.2 -> BCFv2.2)', medianMs: '23.19', iqrMs: '3.74' },
    reference1: { sourceLabel: 'vcf-to-bcf baseline (1T, `bcftools view -O b`)', medianMs: '31.88', iqrMs: '0.28' },
    reference4: { sourceLabel: 'vcf-to-bcf baseline (4T, `bcftools view -O b --threads 3`)', medianMs: '27.08', iqrMs: '0.53' },
  },
  {
    task: 'BCF → VCF',
    detail: 'BCF 2.2 back to VCF 4.2',
    inputMB: '0.24',
    reference: 'bcftools',
    moonwater1: { sourceLabel: 'bcf-to-vcf (1T, BCFv2.2 -> VCFv4.2)', medianMs: '13.46', iqrMs: '0.10' },
    moonwater4: { sourceLabel: 'bcf-to-vcf (auto/4T, BCFv2.2 -> VCFv4.2)', medianMs: '8.69', iqrMs: '1.21' },
    reference1: { sourceLabel: 'bcf-to-vcf baseline (1T, `bcftools view -O v`)', medianMs: '10.41', iqrMs: '0.14' },
    reference4: { sourceLabel: 'bcf-to-vcf baseline (4T, `bcftools view -O v --threads 3`)', medianMs: '11.65', iqrMs: '0.75' },
  },
  {
    task: 'BAM filter',
    detail: 'Keep primary reads with MAPQ ≥ 20',
    inputMB: '1.70',
    reference: 'samtools',
    moonwater1: { sourceLabel: 'bam-filter (1T, MAPQ>=20, primary)', medianMs: '184.06', iqrMs: '2.04' },
    moonwater4: { sourceLabel: 'bam-filter (auto/4T, MAPQ>=20, primary)', medianMs: '56.15', iqrMs: '2.06' },
    reference1: { sourceLabel: 'bam-filter baseline (1T, `samtools view -b -q 20 -F 2308`)', medianMs: '79.12', iqrMs: '1.29' },
    reference4: { sourceLabel: 'bam-filter baseline (4T, `samtools view -b -@ 3 -q 20 -F 2308`)', medianMs: '41.18', iqrMs: '4.54' },
  },
];

export type CompiledRow = { mode: string; note: string; sourceLabel: string; medianMs: string; iqrMs: string; artifactKiB: string };

export const COMPILED_INPUT_MB = '12.04';

export const COMPILED_ROWS: readonly CompiledRow[] = [
  { mode: 'Recipe run by the full CLI', note: '`moonwater run-recipe`', sourceLabel: '`unfused run-recipe`', medianMs: '54.20', iqrMs: '16.80', artifactKiB: '23844.4' },
  { mode: 'Compiled native program', note: '`compile-recipe`, native', sourceLabel: '`compile-recipe (native)`', medianMs: '45.82', iqrMs: '6.15', artifactKiB: '1537.0' },
  { mode: 'Compiled WebAssembly (WASI)', note: '`compile-recipe`, `wasm32-wasip1`', sourceLabel: '`compile-recipe (wasm32-wasip1)`', medianMs: '263.86', iqrMs: '1.66', artifactKiB: '399.8' },
];

/** Same recipe on the "quick" preset's smaller input, where compiling did not help. */
export const QUICK_COMPILED = {
  inputMB: '3.00',
  unfused: { sourceLabel: '`unfused run-recipe`', medianMs: '15.65' },
  native: { sourceLabel: '`compile-recipe (native)`', medianMs: '17.10' },
} as const;

export type Audience = { title: string; body: string; entry: string };

export const AUDIENCES: readonly Audience[] = [
  {
    title: 'Researchers',
    body: 'Quick, dependable answers about your files: read-length and quality summaries, variant counts, coverage across a gene panel, without assembling a stack of tools first.',
    entry: 'Try any tool on a sample file right here in the browser, or use it from Python.',
  },
  {
    title: 'Clinical bioinformaticians',
    body: 'Pre-flight checks for targeted panels with documented, repeatable behaviour: checks that fail loudly (for example on `chr1` versus `1` naming mismatches), deterministic output, and receipts for audit trails. Patient data can stay on the workstation or inside the browser tab.',
    entry: 'Moonwater is not a validated clinical assay; it is plumbing you can inspect.',
  },
  {
    title: 'Research software developers',
    body: 'Building blocks you can adopt one at a time: copy a single tool’s source into your project, depend on the npm or PyPI packages, or compile a recipe into one standalone program.',
    entry: 'Every tool page has a Source tab with the exact, copyable implementation.',
  },
  {
    title: 'Labs with limited connectivity',
    body: 'Checksum-verified offline bundles carry the command-line tool and this whole catalog, including the in-browser workbench, to air-gapped workstations.',
    entry: 'Nothing in Moonwater phones home, checks for updates, or downloads data during a run.',
  },
  {
    title: 'Pipelines and AI agents',
    body: 'A machine-readable catalog, an offline MCP server, structured JSON errors and modules for Nextflow, Snakemake and WDL make the tools safe to call from scripts, workflow engines and agents.',
    entry: 'See the agents page and the machine-readable /llms.txt.',
  },
];

export type GlossaryEntry = { term: string; definition: string };

export const GLOSSARY: readonly GlossaryEntry[] = [
  { term: 'Microtool', definition: 'A small program that does one job, with a written contract describing exactly what it does.' },
  { term: 'Recipe', definition: 'A saved, version-pinned chain of microtools and their settings, such as “filter reads, then summarise them”.' },
  { term: 'Contract', definition: 'The tool’s published promise: accepted inputs, every parameter and default, edge-case handling, errors, and evidence.' },
  { term: 'Streaming', definition: 'Processing data piece by piece as it arrives, instead of loading the whole file first.' },
  { term: 'Thread', definition: 'One of several workers inside a program that can run at the same time on a multi-core computer.' },
  { term: 'WebAssembly (WASM)', definition: 'A portable, sandboxed format that lets compiled programs run inside a web browser at close to native speed.' },
  { term: 'BGZF', definition: 'The block-compressed format behind BAM, BCF and indexed VCF files. Blocks can be unpacked independently.' },
  { term: 'Index (.fai, .bai, .tbi, .csi)', definition: 'A small companion file that records where each region lives inside a large sorted file.' },
  { term: 'SHA-256 fingerprint', definition: 'A short code computed from data. Any change to the data produces a completely different code.' },
  { term: 'Receipt', definition: 'A record of fingerprints for the inputs, tool versions, settings and outputs of a run, which anyone can re-check.' },
  { term: 'OPFS', definition: 'Private file storage that a browser gives each website on your own disk. It is not uploaded anywhere.' },
  { term: 'Lean 4', definition: 'A proof assistant: software that mechanically checks mathematical proofs, used here to check the specifications.' },
];
