import { useMemo, type ReactNode } from 'react';
import { Link } from 'react-router';
import { ArrowDown, ArrowRight, ChevronDown, ExternalLink } from 'lucide-react';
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
import { FusionTable } from '../home/compiler.tsx';
import { FusionScene } from '../home/fusion-scene.tsx';
import { FUSION_ADR, FUSION_PROVENANCE, FUSION_RECORD_PATH, fusionSummary } from '../home/fusion.ts';
import {
  ADR,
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
  QUICK_BENCHMARK_RECORD_PATH,
  QUICK_COMPILED,
  SCOPE,
  type ComparisonRow,
  type EvidenceLink,
  type Timing,
} from '../home/content.ts';
import { groupByDomain, homeStats, type HomeStats } from '../home/stats.ts';
import { Reveal } from '../home/reveal.tsx';
import { WaterBackground } from '../components/water.tsx';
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

type Bridge = { text: string; to: string };

/**
 * One chapter of the home-page story. The left rail carries a dot on the
 * dotted "stream" that runs down the page; each chapter ends with a bridge
 * sentence that sets up the next one.
 */
function Chapter({ id, label, title, lede, bridge, children }: { id: string; label: string; title: string; lede?: ReactNode; bridge?: Bridge; children: ReactNode }) {
  return (
    <section id={id} aria-labelledby={`${id}-heading`} className="mw-chapter relative grid scroll-mt-20 gap-6 lg:grid-cols-[11rem_minmax(0,1fr)] lg:gap-10">
      <div className="lg:pt-2">
        <p className="mw-chapter-label flex items-center gap-3 text-sm font-medium lg:sticky lg:top-24">
          <span aria-hidden="true" className="mw-chapter-dot" />
          {label}
        </p>
      </div>
      <div className="min-w-0 space-y-10">
        <div className="max-w-3xl space-y-4">
          <h2 id={`${id}-heading`} className="text-3xl leading-[1.1] font-medium tracking-[-0.025em] text-balance sm:text-[2.5rem]">{title}</h2>
          {lede ? <p className="text-base leading-7 text-muted-foreground sm:text-lg sm:leading-8">{lede}</p> : null}
        </div>
        {children}
        {bridge ? (
          <a href={`#${bridge.to}`} className="mw-bridge group flex max-w-3xl items-baseline gap-3 pt-6 text-xl leading-snug font-medium tracking-tight text-balance sm:text-2xl">
            <span>{bridge.text}</span>
            <ArrowDown aria-hidden="true" className="size-5 shrink-0 translate-y-1 text-muted-foreground transition-transform group-hover:translate-y-1.5" />
          </a>
        ) : null}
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
    <div className="mw-home pb-8" data-testid="home-page">
      <Hero stats={stats} />
      <div className="mw-story relative space-y-24 pt-16 lg:space-y-32 lg:pt-20">
        <WhyChapter perf={perf} stats={stats} />
        <HowChapter perf={perf} />
        <CompilerChapter />
        <WhereChapter stats={stats} perf={perf} />
        {catalog ? <TryChapter catalog={catalog} /> : null}
        <TrustChapter stats={stats} />
        <BuildChapter />
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------

function Hero({ stats }: { stats: HomeStats }) {
  return (
    <section aria-labelledby="home-title" data-water-zone className="relative space-y-12 pt-2 pb-20 lg:pt-6 lg:pb-28">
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
          megabytes of memory, and the same code runs at close to native speed in the browser, with nothing uploaded.
        </p>
        <div className="flex flex-wrap items-center gap-3">
          <Button asChild size="lg">
            <Link to="/tools">
              Browse the tools <ArrowRight aria-hidden="true" />
            </Link>
          </Button>
          <Button asChild size="lg" variant="outline" className="bg-background">
            <a href="#try">Try it in this page</a>
          </Button>
        </div>
      </div>
    </section>
  );
}

const MIB = 1024 * 1024;

function Provisional({ gitLine, recordedOn }: { gitLine?: string; recordedOn?: string }) {
  if (!gitLine?.endsWith('-dirty')) return null;
  return (
    <>
      {' '}
      <span className="font-medium text-foreground">Provisional:</span> recorded{recordedOn ? ` on ${recordedOn}` : ''} from a working tree with uncommitted changes (
      <span className="mw-num">{gitLine}</span>).
    </>
  );
}

function WhyChapter({ perf, stats }: { perf: PerfStats | undefined; stats: HomeStats }) {
  const figures: Array<{ value: string; label: string }> = [];
  if (perf) {
    figures.push(
      { value: `${(perf.medianPeakBytes / MIB).toFixed(1)} MiB`, label: `median peak memory across ${perf.memory.length} measured workloads` },
      { value: `${Math.round(perf.medianRatio * 100)}%`, label: 'of native speed, median, when the same code runs in a browser engine' },
    );
  }
  figures.push({
    value: '0 bytes',
    label: stats.browserModules ? `uploaded: the ${stats.browserModules.count} browser modules have no network access at all` : 'uploaded: the browser modules have no network access at all',
  });

  return (
    <Chapter
      id="why"
      label="The problem"
      title="Bioinformatics shouldn’t need a server room."
      lede="Most pipelines are built for clusters: tens of gigabytes of memory, a scheduler, and somewhere to send the data. Many clinics, hospitals and research groups have none of that, and sending patient data off-site is often not an option. Moonwater is a library of building blocks for pipelines that need none of it, which is why speed and memory are requirements, not features."
      bridge={{ text: 'How does a genomics tool get by on a few megabytes?', to: 'how' }}
    >
      <Reveal>
        <dl className="mw-stagger grid gap-8 sm:grid-cols-3 sm:gap-10">
          {figures.map((figure) => (
            <div key={figure.label} className="flex flex-col-reverse justify-end gap-2 border-t pt-4">
              <dt className="max-w-[16rem] text-sm leading-6 text-muted-foreground">{figure.label}</dt>
              <dd className="mw-num text-4xl font-medium tracking-tight sm:text-5xl">{figure.value}</dd>
            </div>
          ))}
        </dl>
      </Reveal>
    </Chapter>
  );
}

const HOW_IDEAS: Array<{ title: string; body: string; link: EvidenceLink }> = [
  { title: 'Stream, don’t load', body: 'Read a file once, front to back, keeping only the record in hand. Memory follows the longest read, not the file.', link: ADR.streaming },
  { title: 'One pass, many answers', body: 'A single read of the input feeds every step that needs it, so a QC bundle costs one pass, not four.', link: ADR.fanout },
  { title: 'Parallel, same answer', body: 'Work is split into batches that merge back in a fixed order, so more threads never change the result.', link: ADR.parallel },
];

function HowChapter({ perf }: { perf: PerfStats | undefined }) {
  return (
    <Chapter
      id="how"
      label="The idea"
      title="Don’t hold what you’ve already read."
      lede="A pipeline’s memory mostly goes to data it has finished with. Moonwater tools keep only what the answer needs, so memory stays flat however large the file gets."
      bridge={{ text: 'Chain several tools, and the compiler makes them one pass.', to: 'compile' }}
    >
      <ol className="grid gap-8 sm:grid-cols-3 sm:gap-10">
        {HOW_IDEAS.map((idea, index) => (
          <li key={idea.title} className="space-y-2">
            <p className="mw-num text-xs text-muted-foreground">{String(index + 1).padStart(2, '0')}</p>
            <h3 className="text-lg font-medium tracking-tight">{idea.title}</h3>
            <p className="text-sm leading-6 text-muted-foreground">{idea.body}</p>
            <p className="text-xs"><TextLink link={idea.link} className="mw-num" /></p>
          </li>
        ))}
      </ol>

      {perf ? (
        <figure className="space-y-4">
          <div className="overflow-x-auto">
            <div className="min-w-[36rem]">
              <Reveal>
                <MemoryScatter points={perf.memory} />
              </Reveal>
            </div>
          </div>
          <figcaption className="max-w-3xl text-xs leading-5 text-muted-foreground">
            <span className="font-medium text-foreground">What that looks like.</span> Peak memory against input size for {perf.memory.length} workloads, native and
            single-threaded, on {perf.machine}; {perf.under2MiB} peaked under 2 MiB. Streaming tools sit far below the line; tools that must hold data, such as
            k-mer counting, sit higher and say so in their contract. Inputs go up to {Math.round(Math.max(...perf.memory.map((p) => p.inputBytes)) / MIB)} MiB:
            multi-gigabyte runs have not been benchmarked yet.
            <Provisional gitLine={perf.gitLine} recordedOn={perf.recordedOn} />
          </figcaption>
        </figure>
      ) : null}

      <Collapsible>
        <CollapsibleTrigger className="group inline-flex items-center gap-1 text-left text-sm underline decoration-border underline-offset-4 hover:decoration-foreground">
          All seven techniques, with their memory budgets <ChevronDown aria-hidden="true" className="size-3.5 transition-transform group-data-[state=open]:rotate-180" />
        </CollapsibleTrigger>
        <CollapsibleContent className="mt-4">
          <DesignTable />
        </CollapsibleContent>
      </Collapsible>
    </Chapter>
  );
}

function CompilerChapter() {
  const summary = fusionSummary();
  const pct = (share: number) => Math.round(share * 100);
  return (
    <Chapter
      id="compile"
      label="The compiler"
      title="A chain of tools, compiled into one pass."
      lede="Moonwater’s own intermediate representation sits between a recipe and machine code. It merges steps that read the same data, so each record is parsed once."
      bridge={{ text: 'Tools this small fit somewhere new: a browser tab.', to: 'where' }}
    >
      <figure className="space-y-4">
        <p className="mw-num text-xs text-muted-foreground">
          recipe → <span className="font-medium text-foreground">Moonwater IR</span> → Rust → native or WebAssembly
        </p>
        <FusionScene />
        <figcaption className="max-w-3xl text-xs leading-5 text-muted-foreground">
          <span className="font-medium text-foreground">What the compiled program does with the data.</span> <InlineCode>fastq-qc-bundle</InlineCode> on 106 MB of
          reads, 4 threads, paced by the measured times. Gray blocks are text; ink blocks are parsed records.
        </figcaption>
      </figure>

      <Collapsible>
        <CollapsibleTrigger className="group inline-flex items-center gap-1 text-left text-sm underline decoration-border underline-offset-4 hover:decoration-foreground">
          All five recipes, fused against unfused <ChevronDown aria-hidden="true" className="size-3.5 transition-transform group-data-[state=open]:rotate-180" />
        </CollapsibleTrigger>
        <CollapsibleContent className="mt-6 space-y-4">
          <div className="overflow-x-auto">
            <FusionTable />
          </div>
          <p className="max-w-3xl text-xs leading-5 text-muted-foreground">
            Same input, byte-identical output. On one thread the fused program used {pct(summary.minCpuSaved)}–{pct(summary.maxCpuSaved)}% less CPU but was
            slower on {summary.slowerAt1} of {summary.count} recipes.
          </p>
        </CollapsibleContent>
      </Collapsible>

      <p className="max-w-3xl text-xs leading-5 text-muted-foreground">
        <span className="font-medium text-foreground">Provisional:</span> synthetic inputs on a {FUSION_PROVENANCE.machine}; the code measured was committed
        after the commit the record names (<span className="mw-num">{FUSION_PROVENANCE.gitLine}</span>).{' '}
        <TextLink link={{ label: 'Record', href: githubBlobUrl(FUSION_RECORD_PATH) }} /> · <TextLink link={FUSION_ADR} className="mw-num" />
      </p>
    </Chapter>
  );
}

function DesignTable() {
  return (
    <div className="space-y-3">
      <Reveal>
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
      </Reveal>
      <p className="max-w-3xl text-xs leading-5 text-muted-foreground">
        Budgets are design constants from the decision records, not measurements. Sorting and whole-file comparisons must hold data; those tools declare it
        and stop with a structured error at a declared limit instead of degrading quietly.
      </p>
    </div>
  );
}

function WhereChapter({ stats, perf }: { stats: HomeStats; perf: PerfStats | undefined }) {
  const modules = stats.browserModules;
  return (
    <Chapter
      id="where"
      label="The browser"
      title="Small enough to ship to a browser tab."
      lede="Each tool also compiles to its own WebAssembly module, a few hundred kilobytes with no access to the network, files or clock. The same code that runs on a server runs in the page, at close to the same speed."
      bridge={{ text: 'You don’t have to take our word for it.', to: 'try' }}
    >
      {perf?.speed.length ? (
        <figure className="space-y-4">
          <div className="overflow-x-auto">
            <div className="min-w-[36rem]">
              <Reveal>
                <SpeedStrip ratios={perf.speed} medianRatio={perf.medianRatio} />
              </Reveal>
            </div>
          </div>
          <figcaption className="max-w-3xl text-xs leading-5 text-muted-foreground">
            <span className="font-medium text-foreground">Speed in the browser.</span> Throughput of the WebAssembly build in V8, the engine in Chrome, as a share of
            native, for the {perf.speed.length} workloads measured both ways. Browser runs used smaller inputs and exclude process start-up, which native timings
            include, so values near or above 100% mostly reflect that overhead.
          </figcaption>
        </figure>
      ) : null}

      {modules ? (
        <figure className="space-y-4">
          <div className="overflow-x-auto">
            <div className="min-w-[36rem]">
              <Reveal>
                <ModuleSizeChart sizes={modules.sizes} />
              </Reveal>
            </div>
          </div>
          <figcaption className="flex flex-wrap items-baseline justify-between gap-x-6 gap-y-2 text-xs leading-5 text-muted-foreground">
            <span className="max-w-3xl">
              <span className="font-medium text-foreground">What the page downloads.</span> Module size per tool in snapshot {stats.snapshotId}, grouped by domain.
              Binary formats (BAM, BCF) sit to the right. Every module is checked against its published SHA-256 before it runs.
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

      <Collapsible>
        <CollapsibleTrigger className="group inline-flex items-center gap-1 text-left text-sm underline decoration-border underline-offset-4 hover:decoration-foreground">
          The fine print: head to head with samtools and bcftools <ChevronDown aria-hidden="true" className="size-3.5 transition-transform group-data-[state=open]:rotate-180" />
        </CollapsibleTrigger>
        <CollapsibleContent className="mt-6">
          <FinePrint />
        </CollapsibleContent>
      </Collapsible>
    </Chapter>
  );
}

function TimingCell({ timing, faster }: { timing: Timing; faster: boolean }) {
  return (
    <TableCell className="text-right">
      <span className={cn('mw-num', faster ? 'font-semibold text-foreground' : 'text-muted-foreground')}>{timing.medianMs}</span>
      <span className="mw-num block text-[0.6875rem] text-muted-foreground">±{timing.iqrMs}</span>
    </TableCell>
  );
}

const ms = (timing: Timing) => Number(timing.medianMs);

function FinePrint() {
  const fullCliKiB = Number(COMPILED_ROWS[0].artifactKiB);
  return (
    <div className="grid gap-12 xl:grid-cols-[minmax(0,5fr)_minmax(0,6fr)] xl:gap-14">
      <div className="space-y-4">
        <h3 className="text-base font-medium">Head to head with htslib</h3>
        <p className="text-sm leading-6 text-muted-foreground">
          Median wall time in ms, ± IQR; lower is better and the faster of each pair is bold. samtools and bcftools win single-threaded.
          Moonwater’s ordered parallelism wins VCF↔BCF at four threads.
        </p>
        <Reveal>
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
        </Reveal>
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

      <div className="space-y-4">
        <h3 className="text-base font-medium">Compiling a recipe keeps only what it uses</h3>
        <p className="text-sm leading-6 text-muted-foreground">
          <InlineCode>fastq-qc-bundle</InlineCode> on a {COMPILED_INPUT_MB} MB FASTQ. All three runs produced output with the same SHA-256 (
          <span className="mw-num">{COMPILED_OUTPUT_SHA}…</span>).
        </p>
        <Reveal>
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
        </Reveal>
        <p className="text-xs leading-5 text-muted-foreground">
          Compiling is not automatically faster: on the {QUICK_COMPILED.inputMB} MB <TextLink link={{ label: 'quick preset', href: githubBlobUrl(QUICK_BENCHMARK_RECORD_PATH) }} /> the
          native program took {QUICK_COMPILED.native.medianMs} ms against {QUICK_COMPILED.unfused.medianMs} ms. Compile time is excluded.
        </p>
      </div>
    </div>
  );
}

function TryChapter({ catalog }: { catalog: Catalog }) {
  return (
    <Chapter
      id="try"
      label="Try it"
      title="Run a real QC recipe, right here."
      lede="This is the released fastq-qc-bundle recipe: one filter reads the file once and streams the reads to three summaries. Press Run and your browser fetches the same modules the library publishes and runs them on this page, on public reads or synthetic ones."
      bridge={{ text: 'Same input, same answer, wherever it runs.', to: 'trust' }}
    >
      <RecipeDemo catalog={catalog} />
    </Chapter>
  );
}

function TrustChapter({ stats }: { stats: HomeStats }) {
  const evidence: Array<{ title: string; body: string; link: EvidenceLink }> = [
    {
      title: 'Compared with the tools you know',
      body: `Outputs checked against ${DIFFERENTIAL_REFERENCES.join(', ')} on synthetic and public data, plus a gauntlet of malformed files.`,
      link: { label: 'Differential evidence', to: '/about/validation/differential' },
    },
    {
      title: 'Specifications proved',
      body: `${FORMAL_THEOREM_COUNT} Lean 4 theorems cover interval merging, parallel merge order, wave planning and BGZF round trips. They prove the specifications, not the Rust code.`,
      link: { label: 'Browse the proofs', to: '/about/validation/formal' },
    },
    {
      title: 'A receipt for every run',
      body: 'SHA-256 fingerprints of inputs, tool versions, settings and outputs. Command-line and browser receipts are identical and verify offline.',
      link: { label: 'ADR-0008', to: '/about/decisions/0008-self-certifying-provenance-receipts' },
    },
    {
      title: 'Honest labels',
      body: `${stats.validationNotProvided === stats.validationSubjects ? `All ${stats.validationSubjects}` : `${stats.validationNotProvided} of ${stats.validationSubjects}`} tools and recipes are labelled scientific validation “not provided”. Agreement is shown; fitness for an assay belongs to the lab.`,
      link: { label: 'What the labels mean', to: '/about/validation' },
    },
  ];

  return (
    <Chapter
      id="trust"
      label="Trust"
      title="Change how it runs, not what it computes."
      lede="Threads, chunk sizes and runtimes are execution settings, kept apart from scientific ones. None of them may change the output, and each of these is checked."
      bridge={{ text: 'Ready to build with it?', to: 'start' }}
    >
      <Reveal>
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
      </Reveal>

      <div className="grid gap-12 lg:grid-cols-[minmax(0,3fr)_minmax(0,2fr)] lg:gap-14">
        <dl className="grid gap-x-10 gap-y-8 sm:grid-cols-2">
          {evidence.map((item) => (
            <div key={item.title} className="space-y-2">
              <dt className="text-base font-medium">{item.title}</dt>
              <dd className="space-y-1.5 text-sm leading-6 text-muted-foreground">
                <p>{item.body}</p>
                <p><TextLink link={item.link} /></p>
              </dd>
            </div>
          ))}
        </dl>
        <div className="space-y-3 rounded-lg bg-muted/50 p-5">
          <h3 className="text-sm font-medium">What Moonwater isn’t</h3>
          <ul className="space-y-3 text-sm leading-6">
            {SCOPE.map(([head, rest]) => (
              <li key={head}>
                <span className="font-medium">{head}</span> <span className="text-muted-foreground">{rest}</span>
              </li>
            ))}
          </ul>
        </div>
      </div>
    </Chapter>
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

function BuildChapter() {
  return (
    <Chapter id="start" label="Build" title="Use it from wherever you already work.">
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
    </Chapter>
  );
}
