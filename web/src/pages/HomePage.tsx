import { useMemo, type ReactNode } from 'react';
import { Link } from 'react-router';
import { ArrowDown, ArrowRight, ExternalLink } from 'lucide-react';
import { useCatalog } from '../catalog/catalog-context.ts';
import type { Catalog } from '../catalog/types.ts';
import { CodeBlock, InlineCode, StatusBadge } from '../components/design.tsx';
import { maturityKind } from '../components/status.ts';
import { Button } from '../components/ui/button.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '../components/ui/tabs.tsx';
import { perfStats, type PerfStats } from '../home/perf.ts';
import { RecipeDemo } from '../home/recipe-demo.tsx';
import {
  ADR,
  BENCHMARK_IS_PROVISIONAL,
  BENCHMARK_PROVENANCE,
  BENCHMARK_RECORD_PATH,
  COMPARISON_ROWS,
  DIFFERENTIAL_REFERENCES,
  DOMAIN_ORDER,
  ECOSYSTEM_COMPARISON_PATH,
  FIRST_RUN,
  FORMAL_THEOREM_COUNT,
  INVARIANCE_ROWS,
  LAST_REFERENCE_RUN,
  SCOPE,
  TOOL_TASKS,
  type ComparisonRow,
  type EvidenceLink,
  type Timing,
} from '../home/content.ts';
import { domainLabel, homeStats, type HomeStats } from '../home/stats.ts';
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
 * dotted "stream" that runs down the page; a chapter can end with a bridge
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
  if (!stats || !catalog) return null;

  return (
    <div className="mw-home pb-8" data-testid="home-page">
      <Hero stats={stats} />
      <div className="mw-story relative space-y-24 pt-16 lg:space-y-32 lg:pt-20">
        <ToolsChapter catalog={catalog} />
        <StartChapter />
        <ChecksChapter />
        <SpeedChapter perf={perf} stats={stats} />
        <TryChapter catalog={catalog} />
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------

function Hero({ stats }: { stats: HomeStats }) {
  const facts = [
    `${stats.toolCount} tools`,
    `${stats.recipeCount} recipes`,
    'command line · Python · JavaScript',
    'Linux · macOS · Windows · browser',
    'MIT or Apache-2.0',
  ];
  return (
    <section aria-labelledby="home-title" data-water-zone className="relative space-y-12 pt-2 pb-20 lg:pt-6 lg:pb-28">
      <WaterBackground />
      <div className="space-y-8">
        <p className="mw-num text-xs text-muted-foreground">
          Moonwater · snapshot <span className="text-foreground">{stats.snapshotId}</span>
        </p>
        <h1 id="home-title" className="max-w-4xl text-[2.5rem] leading-[1.04] font-medium tracking-[-0.035em] text-balance sm:text-6xl">
          Genomics tools that run on the computer you already have.
        </h1>
      </div>
      <div className="max-w-xl space-y-7">
        <p className="text-base leading-7 text-muted-foreground sm:text-lg sm:leading-8">
          A library of small tools for FASTQ, BAM, VCF, BED and GFF files. Each does one job, streams its input in a few megabytes of memory, and gives the
          same answer on a laptop, a server or in a browser tab.
        </p>
        <div className="flex flex-wrap items-center gap-3">
          <Button asChild size="lg">
            <a href="#start">
              Get started <ArrowRight aria-hidden="true" />
            </a>
          </Button>
          <Button asChild size="lg" variant="outline" className="bg-background">
            <Link to="/tools">Browse the tools</Link>
          </Button>
        </div>
        <p className="mw-num text-xs leading-5 text-muted-foreground">{facts.join(' · ')}</p>
      </div>
    </section>
  );
}

// ---------------------------------------------------------------------------

type IndexTool = { id: string; name: string; task: string; experimental: boolean };

/** Latest version of each tool, grouped by domain in the order a sequencing run meets them. */
function toolIndex(catalog: Catalog): Array<{ domain: string; label: string; tools: IndexTool[] }> {
  const latest = new Map<string, Catalog['snapshot']['tools'][number]>();
  for (const tool of catalog.snapshot.tools) {
    const seen = latest.get(tool.ref.id);
    if (!seen || seen.ref.version.localeCompare(tool.ref.version, undefined, { numeric: true }) < 0) latest.set(tool.ref.id, tool);
  }
  const groups = new Map<string, IndexTool[]>();
  for (const tool of latest.values()) {
    const entry: IndexTool = { id: tool.ref.id, name: tool.ref.id.replace(/^moonwater\./, ''), task: TOOL_TASKS[tool.ref.id] ?? tool.summary, experimental: tool.maturity === 'experimental' };
    groups.set(tool.domain, [...(groups.get(tool.domain) ?? []), entry]);
  }
  const rank = (domain: string) => {
    const index = (DOMAIN_ORDER as readonly string[]).indexOf(domain);
    return index === -1 ? DOMAIN_ORDER.length : index;
  };
  return [...groups.entries()]
    .sort(([a], [b]) => rank(a) - rank(b) || a.localeCompare(b))
    .map(([domain, tools]) => ({ domain, label: domainLabel(domain), tools: tools.sort((a, b) => a.name.localeCompare(b.name)) }));
}

function ToolsChapter({ catalog }: { catalog: Catalog }) {
  const groups = useMemo(() => toolIndex(catalog), [catalog]);
  return (
    <Chapter
      id="tools"
      label="The tools"
      title="One job per tool, for the files you already have."
      lede="Every tool reads standard files and writes standard files or plain JSON, so you can drop one into a script or a workflow you already run. Each tool’s page gives its inputs, settings, limits and a runnable example."
      bridge={{ text: 'Here’s what using one looks like.', to: 'start' }}
    >
      <div className="grid gap-x-10 gap-y-10 sm:grid-cols-2 xl:grid-cols-3" data-testid="tool-index">
        {groups.map((group) => (
          <section key={group.domain} aria-labelledby={`domain-${group.domain}`} className="space-y-3">
            <h3 id={`domain-${group.domain}`} className="mw-rule flex items-baseline justify-between gap-3 pt-3 text-sm font-medium">
              {group.label}
              <span className="mw-num text-xs font-normal text-muted-foreground">{group.tools.length}</span>
            </h3>
            <ul className="space-y-2.5">
              {group.tools.map((tool) => (
                <li key={tool.id} className="text-sm leading-5">
                  <Link to={`/tools/${tool.id}`} className="font-mono text-[0.8125rem] text-foreground underline decoration-border underline-offset-4 hover:decoration-foreground">
                    {tool.name}
                  </Link>
                  {tool.experimental ? (
                    <span className="ml-2 align-middle">
                      <StatusBadge kind={maturityKind('experimental')}>experimental</StatusBadge>
                    </span>
                  ) : null}
                  <span className="block text-muted-foreground">{tool.task}</span>
                </li>
              ))}
            </ul>
          </section>
        ))}
      </div>

      <div className="grid gap-10 lg:grid-cols-[minmax(0,3fr)_minmax(0,2fr)] lg:gap-14">
        <p className="max-w-2xl text-sm leading-6 text-muted-foreground">
          Gzip and BGZF input is read with <InlineCode>--decompress gzip</InlineCode>; BAM and BCF are read natively. Common chains, such as FASTQ QC or a clinical
          panel check, ship as <Link to="/recipes" className="text-foreground underline decoration-border underline-offset-4 hover:decoration-foreground">recipes</Link>{' '}
          that read the input once.
        </p>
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

// ---------------------------------------------------------------------------

const START_OPTIONS: Array<{ id: string; label: string; body: string; install?: string; usage?: string; link: EvidenceLink }> = [
  {
    id: 'cli',
    label: 'Command line',
    body: 'One binary with every tool and recipe, for Linux, macOS and Windows. The installer checks the release’s SHA-256 sums. Homebrew: brew install gmAnthony/tap/moonwater.',
    install: 'curl -fsSL https://github.com/gmAnthony/Moonwater/releases/latest/download/install.sh | bash',
    usage: 'moonwater list\nmoonwater describe moonwater.bam-depth',
    link: { label: 'Releases and SHA256SUMS', href: GITHUB_RELEASES_URL },
  },
  {
    id: 'python',
    label: 'Python',
    body: 'A typed client for Python 3.10 and later, with no dependencies beyond the standard library.',
    install: 'pip install moonwater',
    usage: 'from moonwater import Moonwater\n\nstats = Moonwater().run("moonwater.seq-stats", config={"format": "fastq"}, input_path="reads.fq")',
    link: { label: 'moonwater on PyPI', href: PYPI_MOONWATER_URL },
  },
  {
    id: 'js',
    label: 'JavaScript',
    body: 'The WebAssembly builds, for browsers and Node.js 22 and later. Files are read locally in slices; nothing is uploaded.',
    install: 'npm install @moonwater/wasm',
    usage: "import { runMoonwaterTool } from '@moonwater/wasm';\n\nconst result = await runMoonwaterTool({ module, config: { format: 'fastq' }, input: file });",
    link: { label: '@moonwater/wasm on npm', href: NPM_WASM_URL },
  },
  {
    id: 'workflows',
    label: 'Workflows',
    body: 'Ready-made modules for Nextflow, Snakemake and WDL, a container image, and a GitHub Action.',
    link: { label: 'Workflow modules', href: WORKFLOW_MODULES_URL },
  },
  {
    id: 'browser',
    label: 'Browser',
    body: 'Nothing to install. Open any tool and press Run example, or run your own file; it never leaves your computer.',
    link: { label: 'Browse the tools', to: '/tools' },
  },
];

function StartChapter() {
  return (
    <Chapter
      id="start"
      label="Get started"
      title="Install it, then run one command."
      lede="Use it from the command line, Python, JavaScript or your workflow manager. Every interface runs the same compiled code."
      bridge={{ text: 'How do you know the numbers are right?', to: 'checks' }}
    >
      <Tabs defaultValue="cli" className="max-w-3xl min-w-0 gap-4">
        <TabsList aria-label="Ways to install" className="max-w-full justify-start overflow-x-auto">
          {START_OPTIONS.map((option) => (
            <TabsTrigger key={option.id} value={option.id}>{option.label}</TabsTrigger>
          ))}
        </TabsList>
        {START_OPTIONS.map((option) => (
          <TabsContent key={option.id} value={option.id} className="min-w-0 space-y-3">
            <p className="text-sm leading-6 text-muted-foreground">{option.body}</p>
            {option.install ? <CodeBlock className="text-xs">{option.install}</CodeBlock> : null}
            {option.usage ? <CodeBlock className="text-xs">{option.usage}</CodeBlock> : null}
            <p className="text-sm"><TextLink link={option.link} /></p>
          </TabsContent>
        ))}
      </Tabs>

      <div className="grid max-w-5xl gap-10 lg:grid-cols-2 lg:gap-12" data-testid="first-run">
        <div className="min-w-0 space-y-3">
          <h3 className="text-base font-medium">A first run</h3>
          <p className="text-sm leading-6 text-muted-foreground">Results are JSON on standard output, or standard files for tools that transform data.</p>
          <CodeBlock className="text-xs">
            {`$ ${FIRST_RUN.command}\n${FIRST_RUN.output}`}
          </CodeBlock>
          <p className="text-xs leading-5 text-muted-foreground">
            Real output from the v1.6.0 release on a two-read FASTQ. Add <InlineCode>--receipt run.json</InlineCode> to record SHA-256 fingerprints of the input,
            tool version, settings and output, which verify offline.
          </p>
        </div>
        <div className="min-w-0 space-y-3">
          <h3 className="text-base font-medium">Nothing is guessed</h3>
          <p className="text-sm leading-6 text-muted-foreground">
            Leave out a required setting, or pass a malformed file, and the tool stops with an error you can parse and a non-zero exit code.
          </p>
          <CodeBlock className="text-xs">
            {`$ ${FIRST_RUN.missingFormatCommand}\n${FIRST_RUN.missingFormatError}`}
          </CodeBlock>
        </div>
      </div>
    </Chapter>
  );
}

// ---------------------------------------------------------------------------

function ChecksChapter() {
  const references = DIFFERENTIAL_REFERENCES.filter((name) => name !== 'tabix');
  const checks: Array<{ title: string; body: ReactNode; link?: EvidenceLink }> = [
    {
      title: 'Unit tests, native and WebAssembly',
      body: 'Every tool has its own Rust tests. CI runs them on every change, once as a native program and once as WebAssembly, so the browser build is tested as the same code.',
    },
    {
      title: 'A second, independent implementation',
      body: 'Every released tool, which is all of them except the ones marked experimental, is also checked in CI against a reference written separately in plain Python that computes the same answers another way.',
    },
    {
      title: 'Compared with the tools you know',
      body: (
        <>
          We compare outputs with {references.join(', ')} on hand-written cases and on seeded random inputs, and run a set of deliberately malformed files. In the
          last full run, on {LAST_REFERENCE_RUN.date} at {LAST_REFERENCE_RUN.version}, all {LAST_REFERENCE_RUN.differentialCases} cases matched or differed only
          in documented ways, {LAST_REFERENCE_RUN.fuzzChecks.toLocaleString('en-US')} of {LAST_REFERENCE_RUN.fuzzChecks.toLocaleString('en-US')} random inputs
          agreed, and all {LAST_REFERENCE_RUN.malformedFiles} malformed files were handled as specified. These need the reference tools installed, so they run
          by hand rather than in CI.
        </>
      ),
      link: { label: 'Comparison details', to: '/about/validation/differential' },
    },
    {
      title: 'Specifications proved',
      body: `${FORMAL_THEOREM_COUNT} Lean 4 theorems prove the rules behind interval merging, parallel merge order, recipe planning and BGZF round trips. They prove the specifications, not the Rust code.`,
      link: { label: 'Browse the proofs', to: '/about/validation/formal' },
    },
  ];

  return (
    <Chapter
      id="checks"
      label="Correctness"
      title="How we check the answers."
      lede="Correctness comes before speed. Each tool’s Validation tab lists its own tests and comparisons."
      bridge={{ text: 'Careful doesn’t have to mean heavy.', to: 'speed' }}
    >
      <ol className="grid max-w-5xl gap-x-12 gap-y-10 sm:grid-cols-2" data-testid="checks">
        {checks.map((check, index) => (
          <li key={check.title} className="mw-rule space-y-2 pt-4">
            <p className="mw-num text-xs text-muted-foreground">{String(index + 1).padStart(2, '0')}</p>
            <h3 className="text-lg font-medium tracking-tight">{check.title}</h3>
            <p className="text-sm leading-6 text-muted-foreground">{check.body}</p>
            {check.link ? <p className="text-sm"><TextLink link={check.link} /></p> : null}
          </li>
        ))}
      </ol>

      <div className="space-y-4">
        <div className="max-w-3xl space-y-2">
          <h3 className="text-base font-medium">Same input, same bytes</h3>
          <p className="text-sm leading-6 text-muted-foreground">
            Threads, chunk sizes and runtimes are execution settings, kept apart from scientific ones. None of them may change the output, and each of these is
            checked.
          </p>
        </div>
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
      </div>
    </Chapter>
  );
}

// ---------------------------------------------------------------------------

const MIB = 1024 * 1024;

function TimingCell({ timing, faster }: { timing: Timing; faster: boolean }) {
  return (
    <TableCell className="text-right">
      <span className={cn('mw-num', faster ? 'font-semibold text-foreground' : 'text-muted-foreground')}>{timing.medianMs}</span>
      <span className="mw-num block text-[0.6875rem] text-muted-foreground">±{timing.iqrMs}</span>
    </TableCell>
  );
}

const ms = (timing: Timing) => Number(timing.medianMs);

const HOW_IDEAS: Array<{ title: string; body: string; link: EvidenceLink }> = [
  { title: 'Stream, don’t load', body: 'Read a file once, front to back, keeping only the record in hand. Memory follows the longest read, not the file.', link: ADR.streaming },
  { title: 'One pass, many answers', body: 'In a recipe, a single read of the input feeds every step that needs it, so a QC bundle costs one pass, not four.', link: ADR.fanout },
  { title: 'Parallel, same answer', body: 'Work is split into batches that merge back in a fixed order, so more threads never change the result.', link: ADR.parallel },
];

function SpeedChapter({ perf, stats }: { perf: PerfStats | undefined; stats: HomeStats }) {
  const figures: Array<{ value: string; label: string }> = [];
  if (perf) {
    figures.push({ value: `${(perf.medianPeakBytes / MIB).toFixed(1)} MiB`, label: `median peak memory across ${perf.memory.length} measured workloads` });
    if (perf.speed.length) figures.push({ value: `${Math.round(perf.medianRatio * 100)}%`, label: 'of native speed, median, when the same code runs in a browser engine' });
  }
  figures.push({
    value: '0 bytes',
    label: stats.browserModules ? `uploaded: the ${stats.browserModules.count} browser modules have no network access at all` : 'uploaded: the browser modules have no network access at all',
  });
  const largestMiB = perf?.memory.length ? Math.round(Math.max(...perf.memory.map((p) => p.inputBytes)) / MIB) : undefined;

  return (
    <Chapter
      id="speed"
      label="Speed and memory"
      title="Bioinformatics shouldn’t need a server room."
      lede="Many clinics and research groups have no cluster, and sending patient data off-site is often not an option. So Moonwater tools are built to run in little memory, on an ordinary computer or inside a browser tab."
      bridge={{ text: 'You don’t have to take our word for it.', to: 'try' }}
    >
      <dl className="grid gap-8 sm:grid-cols-3 sm:gap-10">
        {figures.map((figure) => (
          <div key={figure.label} className="flex flex-col-reverse justify-end gap-2 border-t pt-4">
            <dt className="max-w-[16rem] text-sm leading-6 text-muted-foreground">{figure.label}</dt>
            <dd className="mw-num text-4xl font-medium tracking-tight sm:text-5xl">{figure.value}</dd>
          </div>
        ))}
      </dl>
      {perf ? (
        <p className="max-w-3xl text-xs leading-5 text-muted-foreground">
          Native, single-threaded runs on {perf.machine}, inputs up to {largestMiB} MiB; multi-gigabyte inputs have not been benchmarked yet. Tools that must hold
          data, such as k-mer counting or sorting, use more and say so on their page.
          {perf.gitLine?.endsWith('-dirty') ? (
            <>
              {' '}
              <span className="font-medium text-foreground">Provisional:</span> recorded{perf.recordedOn ? ` on ${perf.recordedOn}` : ''} from a working tree with
              uncommitted changes (<span className="mw-num">{perf.gitLine}</span>).
            </>
          ) : null}
        </p>
      ) : null}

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

      <div className="max-w-4xl space-y-4">
        <h3 className="text-base font-medium">Next to samtools and bcftools</h3>
        <p className="max-w-3xl text-sm leading-6 text-muted-foreground">
          Median wall time in ms, ± IQR; lower is better and the faster of each pair is bold. samtools and bcftools win single-threaded. Moonwater’s ordered
          parallelism wins VCF↔BCF at four threads.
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
        <p className="max-w-3xl text-xs leading-5 text-muted-foreground">
          {BENCHMARK_IS_PROVISIONAL ? (
            <>
              <span className="font-medium text-foreground">Provisional:</span> recorded from a working tree with uncommitted changes (
              <span className="mw-num">{BENCHMARK_PROVENANCE.gitLine}</span>).{' '}
            </>
          ) : null}
          {BENCHMARK_PROVENANCE.machine}; {BENCHMARK_PROVENANCE.references}; {BENCHMARK_PROVENANCE.method}. Small inputs: on whole-genome BAMs htslib remains
          faster, see the <TextLink link={{ label: 'ecosystem comparison', href: githubBlobUrl(ECOSYSTEM_COMPARISON_PATH) }} />. Full{' '}
          <TextLink link={{ label: 'record', href: githubBlobUrl(BENCHMARK_RECORD_PATH) }} />.
        </p>
      </div>
    </Chapter>
  );
}

// ---------------------------------------------------------------------------

function TryChapter({ catalog }: { catalog: Catalog }) {
  return (
    <Chapter
      id="try"
      label="Try it"
      title="Run a real QC recipe, right here."
      lede="This is the released fastq-qc-bundle recipe: one filter reads the file once and streams the reads to three summaries. Press Run and your browser fetches the same modules the library publishes and runs them on this page, on public reads or synthetic ones."
    >
      <RecipeDemo catalog={catalog} />
    </Chapter>
  );
}
