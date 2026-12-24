import { useMemo, type ReactNode } from 'react';
import { Link } from 'react-router';
import { ArrowRight, ChevronDown, ExternalLink } from 'lucide-react';
import { useCatalog } from '../catalog/catalog-context.ts';
import type { Catalog } from '../catalog/types.ts';
import { CodeBlock, InlineCode } from '../components/design.tsx';
import { Button } from '../components/ui/button.tsx';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '../components/ui/collapsible.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '../components/ui/tabs.tsx';
import { MemoryScatter, ModuleSizeChart, SpeedStrip } from '../home/charts.tsx';
import { perfStats, type PerfStats } from '../home/perf.ts';
import { RecipeDemo } from '../home/recipe-demo.tsx';
import {
  BENCHMARK_IS_PROVISIONAL,
  BENCHMARK_PROVENANCE,
  BENCHMARK_RECORD_PATH,
  COMPARISON_ROWS,
  COMPILED_INPUT_MB,
  COMPILED_OUTPUT_SHA,
  COMPILED_ROWS,
  DESIGN_ROWS,
  DIFFERENTIAL_REFERENCES,
  ECOSYSTEM_COMPARISON_PATH,
  FORMAL_THEOREM_COUNT,
  INVARIANCE_ROWS,
  PRINCIPLES,
  QUICK_BENCHMARK_RECORD_PATH,
  QUICK_COMPILED,
  SCOPE,
  type ComparisonRow,
  type EvidenceLink,
  type Timing,
} from '../home/content.ts';
import { groupByDomain, homeStats, type HomeStats } from '../home/stats.ts';
import { WaterBackground } from '../home/water.tsx';
import { GITHUB_RELEASES_URL, NPM_WASM_URL, PYPI_MOONWATER_URL, WORKFLOW_MODULES_URL, githubBlobUrl } from '../lib/links.ts';
import { cn } from '../lib/utils.ts';
import '../home/home.css';

/** Renders `code` spans inside otherwise plain text. */
function Prose({ text }: { text: string }) {
  const parts = text.split('`');
  return <>{parts.map((part, index) => (index % 2 === 1 ? <InlineCode key={index}>{part}</InlineCode> : part))}</>;
}

function TextLink({ link, className }: { link: EvidenceLink; className?: string }) {
  const base = cn('text-foreground underline decoration-border underline-offset-4 transition-colors hover:decoration-foreground', className);
  if (link.to) return <Link to={link.to} className={base}>{link.label}</Link>;
  return (
    <a href={link.href} target="_blank" rel="noreferrer" className={cn(base, 'inline-flex items-center gap-1')}>
      {link.label}
      <ExternalLink aria-hidden="true" className="size-3" />
    </a>
  );
}

function Section({ id, number, label, title, lede, children }: { id: string; number: string; label: string; title: string; lede?: ReactNode; children: ReactNode }) {
  return (
    <section id={id} aria-labelledby={`${id}-heading`} className="mw-rule grid scroll-mt-20 gap-6 pt-5 lg:grid-cols-[11rem_minmax(0,1fr)] lg:gap-10">
      <p className="flex items-baseline gap-3 text-sm lg:flex-col lg:gap-1">
        <span className="mw-num text-xs text-muted-foreground">{number}</span>
        <span className="font-medium">{label}</span>
      </p>
      <div className="min-w-0 space-y-8">
        <div className="max-w-3xl space-y-3">
          <h2 id={`${id}-heading`} className="text-2xl leading-tight font-medium tracking-[-0.02em] text-balance sm:text-[1.875rem]">{title}</h2>
          {lede ? <p className="text-base leading-7 text-muted-foreground">{lede}</p> : null}
        </div>
        {children}
      </div>
    </section>
  );
}

export function HomePage() {
  const state = useCatalog();
  const catalog = state.status === 'ready' ? state.catalog : undefined;
  const stats = useMemo(() => (catalog ? homeStats(catalog) : undefined), [catalog]);
  const perf = useMemo(() => (catalog ? perfStats(catalog.documents.benchmarks, catalog.documents.documentation) : undefined), [catalog]);
  if (!stats) return null;

  return (
    <div className="mw-home space-y-20 pb-8 lg:space-y-24" data-testid="home-page">
      <Hero stats={stats} perf={perf} />
      <PerformanceSection perf={perf} />
      {catalog ? <DemoSection catalog={catalog} /> : null}
      <DesignSection />
      <MeasuredSection stats={stats} />
      <InvarianceSection />
      <PrinciplesSection />
      <EvidenceSection stats={stats} />
      <StartSection />
    </div>
  );
}

// ---------------------------------------------------------------------------

function Hero({ stats, perf }: { stats: HomeStats; perf: PerfStats | undefined }) {
  const modules = stats.browserModules;
  const facts: Array<{ value: string; label: string }> = [];
  if (perf) {
    facts.push(
      { value: `${(perf.medianPeakBytes / MIB).toFixed(1)} MiB`, label: `median peak memory across ${perf.memory.length} measured workloads on a laptop` },
      { value: `${Math.round(perf.medianRatio * 100)}%`, label: 'of native speed, median, when the same code runs in a browser engine' },
    );
  }
  facts.push({ value: String(stats.toolCount), label: `single-purpose tools in ${stats.domains.length} domains, plus ${stats.recipeCount} recipes` });
  if (modules) facts.push({ value: '0', label: `imports across ${modules.count} browser modules: no network, file or clock access` });
  facts.push({ value: String(FORMAL_THEOREM_COUNT), label: 'specification theorems machine-checked in Lean 4' });

  return (
    <section aria-labelledby="home-title" className="space-y-12">
      <div data-water-zone className="relative space-y-12 pt-2 pb-16 lg:pt-6 lg:pb-24">
        <WaterBackground />
        <div className="space-y-8">
          <p className="mw-num text-xs text-muted-foreground">
            Moonwater · snapshot <span className="text-foreground">{stats.snapshotId}</span> · MIT OR Apache-2.0
          </p>
          <h1 id="home-title" className="max-w-4xl text-[2.5rem] leading-[1.04] font-medium tracking-[-0.035em] text-balance sm:text-6xl">
            Genomics tools that run on the computer you already have.
          </h1>
        </div>
        <div className="max-w-xl space-y-7">
          <p className="text-base leading-7 text-muted-foreground sm:text-lg sm:leading-8">
            Small, verifiable Rust tools for FASTQ, BAM, VCF, BED and GFF. They stream data instead of loading it, so most run in a few
            megabytes of memory, and the same code runs at close to native speed in the browser’s WebAssembly engine, with nothing uploaded.
          </p>
          <div className="flex flex-wrap items-center gap-3">
            <Button asChild size="lg">
              <Link to="/tools">
                Browse the tools <ArrowRight aria-hidden="true" />
              </Link>
            </Button>
            <Button asChild size="lg" variant="outline" className="bg-background">
              <a href="#start">Install</a>
            </Button>
          </div>
        </div>
      </div>
      <dl className="mw-rule grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-5">
        {facts.map((fact, index) => (
          <div key={index} className={cn('flex flex-col-reverse justify-end gap-1.5 py-5 pr-4', index > 0 && 'lg:border-l lg:pl-5')}>
            <dt className="max-w-[15rem] text-xs leading-5 text-muted-foreground">{fact.label}</dt>
            <dd className="mw-num text-3xl font-medium tracking-tight">{fact.value}</dd>
          </div>
        ))}
      </dl>
    </section>
  );
}

const MIB = 1024 * 1024;

function PerformanceSection({ perf }: { perf: PerfStats | undefined }) {
  return (
    <Section
      id="performance"
      number="01"
      label="Performance"
      title="Bioinformatics shouldn’t need a server room."
      lede="Most pipelines are built for clusters: tens of gigabytes of memory, a scheduler, and somewhere to send the data. Many clinics, hospitals and research groups have none of that, and sending patient data off-site is often not an option. Moonwater is a library of building blocks for pipelines that need none of it: tools lean enough that what you build with them can run on an ordinary laptop, offline or in a browser tab. That is why speed and memory are requirements, not features."
    >
      {perf ? (
        <div className="space-y-12">
          <figure className="space-y-4">
            <div className="overflow-x-auto">
              <div className="min-w-[36rem]">
                <MemoryScatter points={perf.memory} />
              </div>
            </div>
            <figcaption className="border-t pt-3 text-xs leading-5 text-muted-foreground">
              <span className="font-medium text-foreground">Fig. 1</span> Peak memory against input size for {perf.memory.length} workloads, native, single-threaded,
              on {perf.machine}. {perf.under2MiB} of them peaked under 2 MiB. Streaming tools stay far below the line whatever the input size; tools that
              must hold data, such as k-mer counting and VCF concordance, sit higher. Inputs go up to {Math.round(Math.max(...perf.memory.map((p) => p.inputBytes)) / MIB)} MiB:
              multi-gigabyte runs have not been benchmarked yet.
            </figcaption>
          </figure>
          {perf.speed.length ? (
            <figure className="space-y-4">
              <div className="overflow-x-auto">
                <div className="min-w-[36rem]">
                  <SpeedStrip ratios={perf.speed} medianRatio={perf.medianRatio} />
                </div>
              </div>
              <figcaption className="border-t pt-3 text-xs leading-5 text-muted-foreground">
                <span className="font-medium text-foreground">Fig. 2</span> Throughput of the same code compiled to WebAssembly and run in V8, the engine in Chrome,
                as a share of native, for the {perf.speed.length} workloads measured both ways. Browser runs used smaller inputs and exclude process start-up,
                which native timings include, so values near or above 100% mostly reflect that overhead.
              </figcaption>
            </figure>
          ) : null}
          <p className="max-w-3xl text-xs leading-5 text-muted-foreground">
            From the benchmark records in the sealed catalog; each tool’s Benchmarks tab has the method and variability.
            {perf.gitLine?.endsWith('-dirty') ? (
              <>
                {' '}
                <span className="font-medium text-foreground">Provisional:</span> recorded{perf.recordedOn ? ` on ${perf.recordedOn}` : ''} from a working tree with
                uncommitted changes (<span className="mw-num">{perf.gitLine}</span>).
              </>
            ) : null}
          </p>
        </div>
      ) : null}
    </Section>
  );
}

function DemoSection({ catalog }: { catalog: Catalog }) {
  return (
    <Section
      id="demo"
      number="02"
      label="Demo"
      title="Watch the modules run in this page."
      lede="This is the released fastq-qc-bundle recipe: seq-filter reads the file once and streams the surviving reads to seq-stats, seq-qual and seq-kmer. Press Run and your browser downloads the same WebAssembly modules the library publishes and runs them here, on synthetic reads."
    >
      <RecipeDemo catalog={catalog} />
    </Section>
  );
}

function PrinciplesSection() {
  return (
    <Section id="principles" number="06" label="Principles" title="Built the way a methods section should read: explicit, checkable, repeatable.">
      <ol className="grid gap-x-10 gap-y-8 sm:grid-cols-2">
        {PRINCIPLES.map((principle, index) => (
          <li key={principle.title} className="space-y-2 border-t pt-4">
            <h3 className="flex items-baseline gap-3 text-base font-medium">
              <span className="mw-num text-xs text-muted-foreground">{String.fromCharCode(97 + index)}</span>
              {principle.title}
            </h3>
            <p className="text-sm leading-6 text-muted-foreground">{principle.body}</p>
            <p className="text-sm">
              <TextLink link={principle.link} />
            </p>
          </li>
        ))}
      </ol>
    </Section>
  );
}

function InvarianceSection() {
  return (
    <Section
      id="invariance"
      number="05"
      label="Determinism"
      title="Change how it runs, not what it computes."
      lede="Execution settings are kept apart from scientific ones. These are the variations held to identical output, and the record that says so."
    >
      <Table className="mw-table min-w-[38rem]">
        <TableHeader>
          <TableRow>
            <TableHead>Run with</TableHead>
            <TableHead>Compared with</TableHead>
            <TableHead>Result</TableHead>
            <TableHead className="text-right">Record</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {INVARIANCE_ROWS.map((row) => (
            <TableRow key={row.variation}>
              <TableCell className="font-medium whitespace-normal">{row.variation}</TableCell>
              <TableCell className="whitespace-normal text-muted-foreground"><Prose text={row.baseline} /></TableCell>
              <TableCell className="whitespace-normal">{row.result}</TableCell>
              <TableCell className="text-right whitespace-nowrap"><TextLink link={row.evidence} className="mw-num text-xs" /></TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </Section>
  );
}

// ---------------------------------------------------------------------------

function TimingCell({ timing, faster }: { timing: Timing; faster: boolean }) {
  return (
    <TableCell className="text-right">
      <span className={cn('mw-num', faster ? 'font-semibold text-foreground' : 'text-muted-foreground')}>{timing.medianMs}</span>
      <span className="mw-num block text-[0.6875rem] text-muted-foreground">±{timing.iqrMs}</span>
    </TableCell>
  );
}

const ms = (timing: Timing) => Number(timing.medianMs);

function MeasuredSection({ stats }: { stats: HomeStats }) {
  const modules = stats.browserModules;
  const fullCliKiB = Number(COMPILED_ROWS[0].artifactKiB);
  return (
    <Section
      id="measured"
      number="04"
      label="Footprint"
      title="Small enough to ship to a browser tab."
      lede="Each tool compiles to its own WebAssembly module. The numbers below are read from the sealed catalog and from committed benchmark records."
    >
      {modules ? (
        <figure className="space-y-4">
          <div className="overflow-x-auto">
            <div className="min-w-[36rem]">
              <ModuleSizeChart sizes={modules.sizes} />
            </div>
          </div>
          <figcaption className="flex flex-wrap items-baseline justify-between gap-x-6 gap-y-2 border-t pt-3 text-xs leading-5 text-muted-foreground">
            <span>
              <span className="font-medium text-foreground">Fig. 3</span> Browser module size per tool in snapshot {stats.snapshotId}, one tick per tool, grouped by domain.
              Tools for binary formats (BAM, BCF) sit to the right of text-format tools. Every module is checked against its published SHA-256 before it runs.
            </span>
            <Collapsible>
              <CollapsibleTrigger className="group inline-flex items-center gap-1 text-foreground underline decoration-border underline-offset-4 hover:decoration-foreground">
                Data <ChevronDown aria-hidden="true" className="size-3 transition-transform group-data-[state=open]:rotate-180" />
              </CollapsibleTrigger>
              <CollapsibleContent className="mt-3 w-full">
                <dl className="mw-num grid gap-x-8 gap-y-3 text-[0.6875rem] sm:grid-cols-2 lg:grid-cols-3">
                  {groupByDomain(modules.sizes).map((group) => (
                    <div key={group.domain}>
                      <dt className="font-sans text-xs font-medium text-foreground">{group.label}</dt>
                      {group.tools.map((tool) => (
                        <dd key={tool.id} className="flex justify-between gap-2">
                          <span>{tool.id}</span>
                          <span className="text-foreground">{Math.round(tool.bytes / 1024)} KiB</span>
                        </dd>
                      ))}
                    </div>
                  ))}
                </dl>
              </CollapsibleContent>
            </Collapsible>
          </figcaption>
        </figure>
      ) : null}

      <div className="grid gap-12 xl:grid-cols-[minmax(0,5fr)_minmax(0,6fr)] xl:gap-14">
        <div className="space-y-4">
          <h3 className="text-base font-medium">Compiling a recipe keeps only what it uses</h3>
          <p className="text-sm leading-6 text-muted-foreground">
            <InlineCode>fastq-qc-bundle</InlineCode> on a {COMPILED_INPUT_MB} MB FASTQ. All three runs produced output with the same SHA-256 (
            <span className="mw-num">{COMPILED_OUTPUT_SHA}…</span>).
          </p>
          <Table className="mw-table">
            <TableHeader>
              <TableRow>
                <TableHead>Program</TableHead>
                <TableHead className="w-[40%]">Size</TableHead>
                <TableHead className="text-right">Run, ms</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {COMPILED_ROWS.map((row) => {
                const kib = Number(row.artifactKiB);
                return (
                  <TableRow key={row.mode}>
                    <TableCell>
                      <span className="font-medium">{row.mode}</span>
                      <span className="mw-num block text-[0.6875rem] text-muted-foreground">{row.note}</span>
                    </TableCell>
                    <TableCell>
                      <span className="mw-num block text-xs">{Math.round(kib).toLocaleString('en-US')} KiB</span>
                      <span aria-hidden="true" className="mw-hbar mt-1.5 block" style={{ width: `${Math.max(1.5, (kib / fullCliKiB) * 100)}%` }} />
                    </TableCell>
                    <TableCell className="text-right">
                      <span className="mw-num">{row.medianMs}</span>
                      <span className="mw-num block text-[0.6875rem] text-muted-foreground">±{row.iqrMs}</span>
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
          <p className="text-xs leading-5 text-muted-foreground">
            Compiling is not automatically faster: on the {QUICK_COMPILED.inputMB} MB <TextLink link={{ label: 'quick preset', href: githubBlobUrl(QUICK_BENCHMARK_RECORD_PATH) }} /> the
            native program took {QUICK_COMPILED.native.medianMs} ms against {QUICK_COMPILED.unfused.medianMs} ms. Compile time is excluded.
          </p>
        </div>

        <div className="space-y-4">
          <h3 className="text-base font-medium">Head to head with htslib</h3>
          <p className="text-sm leading-6 text-muted-foreground">
            Median wall time in ms, ± IQR; lower is better and the faster of each pair is bold. samtools and bcftools win single-threaded.
            Moonwater’s ordered parallelism wins VCF↔BCF at four threads.
          </p>
          <Table className="mw-table min-w-[30rem]">
            <TableHeader>
              <TableRow>
                <TableHead>Task</TableHead>
                <TableHead className="text-right">Moonwater<br />1 thread</TableHead>
                <TableHead className="text-right">htslib<br />1 thread</TableHead>
                <TableHead className="text-right">Moonwater<br />4 threads</TableHead>
                <TableHead className="text-right">htslib<br />4 threads</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {COMPARISON_ROWS.map((row: ComparisonRow) => (
                <TableRow key={row.task}>
                  <TableCell>
                    <span className="font-medium">{row.task}</span>
                    <span className="block text-[0.6875rem] text-muted-foreground">
                      {row.reference} · {row.inputMB} MB
                    </span>
                  </TableCell>
                  <TimingCell timing={row.moonwater1} faster={ms(row.moonwater1) < ms(row.reference1)} />
                  <TimingCell timing={row.reference1} faster={ms(row.reference1) <= ms(row.moonwater1)} />
                  <TimingCell timing={row.moonwater4} faster={ms(row.moonwater4) < ms(row.reference4)} />
                  <TimingCell timing={row.reference4} faster={ms(row.reference4) <= ms(row.moonwater4)} />
                </TableRow>
              ))}
            </TableBody>
          </Table>
          <p className="text-xs leading-5 text-muted-foreground">
            {BENCHMARK_IS_PROVISIONAL ? (
              <>
                <span className="font-medium text-foreground">Provisional:</span> recorded from a working tree with uncommitted changes (
                <span className="mw-num">{BENCHMARK_PROVENANCE.gitLine}</span>).{' '}
              </>
            ) : null}
            {BENCHMARK_PROVENANCE.machine}; {BENCHMARK_PROVENANCE.references}; {BENCHMARK_PROVENANCE.method}. Small inputs: on whole-genome BAMs
            htslib remains faster, see the <TextLink link={{ label: 'ecosystem comparison', href: githubBlobUrl(ECOSYSTEM_COMPARISON_PATH) }} />. Full{' '}
            <TextLink link={{ label: 'record', href: githubBlobUrl(BENCHMARK_RECORD_PATH) }} />.
          </p>
        </div>
      </div>
    </Section>
  );
}

function DesignSection() {
  return (
    <Section
      id="design"
      number="03"
      label="Design"
      title="Fast because it avoids work, not because it cuts corners."
      lede="Stream rather than load, read once rather than twice, and never let parallelism change the answer. Budgets are design constants from the decision records, not measurements."
    >
      <Table className="mw-table min-w-[44rem]">
        <TableHeader>
          <TableRow>
            <TableHead>Technique</TableHead>
            <TableHead>Effect</TableHead>
            <TableHead>Budget</TableHead>
            <TableHead className="text-right">Decision</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {DESIGN_ROWS.map((row) => (
            <TableRow key={row.name}>
              <TableCell className="font-medium whitespace-nowrap">{row.name}</TableCell>
              <TableCell className="whitespace-normal text-muted-foreground">{row.effect}</TableCell>
              <TableCell className="mw-num text-xs whitespace-normal">{row.budget}</TableCell>
              <TableCell className="text-right whitespace-nowrap"><TextLink link={row.evidence} className="mw-num text-xs" /></TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <p className="max-w-3xl text-sm leading-6 text-muted-foreground">
        Sorting and whole-file comparisons must hold data. Those tools declare it in their contract and stop with a structured error at a
        declared limit instead of degrading quietly.
      </p>
    </Section>
  );
}

function EvidenceSection({ stats }: { stats: HomeStats }) {
  const evidence: Array<{ title: string; body: string; link: EvidenceLink }> = [
    {
      title: 'Differential testing',
      body: `Outputs compared with ${DIFFERENTIAL_REFERENCES.join(', ')} on synthetic and public data, plus a gauntlet of malformed files.`,
      link: { label: 'Differential evidence', to: '/about/validation/differential' },
    },
    {
      title: 'Formal specifications',
      body: `${FORMAL_THEOREM_COUNT} Lean 4 theorems cover interval merging, parallel merge order, wave planning and BGZF round trips. They prove the specifications, not the Rust code.`,
      link: { label: 'Browse the proofs', to: '/about/validation/formal' },
    },
    {
      title: 'Provenance receipts',
      body: 'SHA-256 fingerprints of inputs, tool versions, scientific settings and outputs. CLI and browser receipts are identical and verify offline.',
      link: { label: 'ADR-0008', to: '/about/decisions/0008-self-certifying-provenance-receipts' },
    },
    {
      title: 'Validation labels',
      body: `${stats.validationNotProvided === stats.validationSubjects ? `All ${stats.validationSubjects}` : `${stats.validationNotProvided} of ${stats.validationSubjects}`} tools and recipes are labelled scientific validation “not provided”. Agreement with references is shown; fitness for an assay belongs to the lab.`,
      link: { label: 'What the labels mean', to: '/about/validation' },
    },
  ];

  return (
    <Section id="evidence" number="07" label="Evidence" title="Every claim links to the evidence, including what it does not show.">
      <div className="grid gap-12 lg:grid-cols-[minmax(0,3fr)_minmax(0,2fr)] lg:gap-14">
        <dl className="divide-y border-y">
          {evidence.map((item) => (
            <div key={item.title} className="grid gap-1 py-4 sm:grid-cols-[11rem_minmax(0,1fr)] sm:gap-6">
              <dt className="text-sm font-medium">{item.title}</dt>
              <dd className="space-y-1.5 text-sm leading-6 text-muted-foreground">
                <p>{item.body}</p>
                <p><TextLink link={item.link} /></p>
              </dd>
            </div>
          ))}
        </dl>
        <div className="space-y-3">
          <h3 className="text-sm font-medium">Scope</h3>
          <ul className="space-y-3 text-sm leading-6">
            {SCOPE.map(([head, rest]) => (
              <li key={head}>
                <span className="font-medium">{head}</span> <span className="text-muted-foreground">{rest}</span>
              </li>
            ))}
          </ul>
        </div>
      </div>
    </Section>
  );
}

const START_OPTIONS: Array<{ id: string; label: string; body: string; command?: string; link: EvidenceLink }> = [
  {
    id: 'cli',
    label: 'Command line',
    body: 'One binary with every tool and recipe. The installer verifies release checksums.',
    command: 'curl -fsSL https://github.com/gmAnthony/Moonwater/releases/latest/download/install.sh | bash',
    link: { label: 'Releases and SHA256SUMS', href: GITHUB_RELEASES_URL },
  },
  {
    id: 'python',
    label: 'Python',
    body: 'Typed, standard-library-only client that bundles the binary.',
    command: 'pip install moonwater',
    link: { label: 'moonwater on PyPI', href: PYPI_MOONWATER_URL },
  },
  {
    id: 'js',
    label: 'JavaScript',
    body: 'Streaming WebAssembly tools for zero-upload browser and Node.js apps.',
    command: 'npm install @moonwater/wasm',
    link: { label: '@moonwater/wasm on npm', href: NPM_WASM_URL },
  },
  {
    id: 'workflows',
    label: 'Workflows',
    body: 'Pre-flight QC modules for Nextflow, Snakemake and WDL, plus a GitHub Action.',
    link: { label: 'Workflow modules', href: WORKFLOW_MODULES_URL },
  },
  {
    id: 'browser',
    label: 'Browser',
    body: 'Open any tool and press Run example. It runs locally on a sample file; nothing to install.',
    link: { label: 'Browse the tools', to: '/tools' },
  },
];

function StartSection() {
  return (
    <Section id="start" number="08" label="Install" title="Use it from wherever you already work.">
      <Tabs defaultValue="cli" className="max-w-3xl gap-4">
        <TabsList aria-label="Ways to install" className="justify-start">
          {START_OPTIONS.map((option) => (
            <TabsTrigger key={option.id} value={option.id}>{option.label}</TabsTrigger>
          ))}
        </TabsList>
        {START_OPTIONS.map((option) => (
          <TabsContent key={option.id} value={option.id} className="space-y-3">
            <p className="text-sm leading-6 text-muted-foreground">{option.body}</p>
            {option.command ? <CodeBlock className="text-xs">{option.command}</CodeBlock> : null}
            <p className="text-sm"><TextLink link={option.link} /></p>
          </TabsContent>
        ))}
      </Tabs>
    </Section>
  );
}
