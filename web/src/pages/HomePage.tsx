import { useMemo, useState, type ReactNode } from 'react';
import { Link, useSearchParams } from 'react-router';
import { ArrowDown, ArrowRight, ExternalLink, Pause, Play } from 'lucide-react';
import { useCatalog } from '../catalog/catalog-context.ts';
import { CodeBlock, InlineCode } from '../components/design.tsx';
import { Badge } from '../components/ui/badge.tsx';
import { Button } from '../components/ui/button.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '../components/ui/tabs.tsx';
import {
  BackpressureAnim,
  FanoutAnim,
  FusionAnim,
  HeroFlow,
  IndexAnim,
  OneSourceAnim,
  ParallelAnim,
  ReceiptAnim,
  SandboxAnim,
  StreamingAnim,
  WavesAnim,
} from '../home/animations.tsx';
import {
  AUDIENCES,
  BENCHMARK_CONDITIONS,
  BENCHMARK_RECORD_PATH,
  COMPARISON_ROWS,
  COMPILED_INPUT_MB,
  COMPILED_ROWS,
  DIFFERENTIAL_REFERENCES,
  ECOSYSTEM_COMPARISON_PATH,
  FORMAL_THEOREM_COUNT,
  GLOSSARY,
  QUICK_BENCHMARK_RECORD_PATH,
  QUICK_COMPILED,
  TECHNIQUES,
  type ComparisonRow,
  type EvidenceLink,
  type Technique,
  type Timing,
} from '../home/content.ts';
import { MotionContext, prefersReducedMotion } from '../home/motion-context.ts';
import { formatKiB, homeStats, type HomeStats } from '../home/stats.ts';
import { GITHUB_RELEASES_URL, NPM_WASM_URL, PYPI_MOONWATER_URL, WORKFLOW_MODULES_URL, githubBlobUrl } from '../lib/links.ts';
import { cn } from '../lib/utils.ts';
import '../home/home.css';

const SECTIONS = [
  { id: 'what', label: 'What it is' },
  { id: 'who', label: 'Who it’s for' },
  { id: 'how', label: 'How it fits' },
  { id: 'performance', label: 'Performance' },
  { id: 'measured', label: 'Measured' },
  { id: 'evidence', label: 'Evidence' },
  { id: 'start', label: 'Get started' },
  { id: 'glossary', label: 'Glossary' },
];

const TECHNIQUE_ANIMATIONS: Record<string, () => ReactNode> = {
  streaming: () => <StreamingAnim />,
  backpressure: () => <BackpressureAnim />,
  fanout: () => <FanoutAnim />,
  waves: () => <WavesAnim />,
  parallel: () => <ParallelAnim />,
  index: () => <IndexAnim />,
  browser: () => <SandboxAnim />,
  compiled: () => <FusionAnim />,
};

/** Renders `code` spans inside otherwise plain sentences. */
function Prose({ text }: { text: string }) {
  const parts = text.split('`');
  return (
    <>
      {parts.map((part, index) => (index % 2 === 1 ? <InlineCode key={index}>{part}</InlineCode> : part))}
    </>
  );
}

function TextLink({ to, href, children }: { to?: string; href?: string; children: ReactNode }) {
  const className = 'font-medium text-foreground underline decoration-border underline-offset-4 transition-colors hover:decoration-foreground';
  if (to) return <Link to={to} className={className}>{children}</Link>;
  return (
    <a href={href} target="_blank" rel="noreferrer" className={cn(className, 'inline-flex items-center gap-1')}>
      {children}
      <ExternalLink aria-hidden="true" className="size-3" />
    </a>
  );
}

function Section({ id, eyebrow, title, intro, children }: { id: string; eyebrow: string; title: string; intro?: ReactNode; children: ReactNode }) {
  return (
    <section id={id} aria-labelledby={`${id}-heading`} className="scroll-mt-32 space-y-8">
      <div className="max-w-3xl space-y-3">
        <p className="mw-accent-text font-mono text-xs font-medium tracking-wide uppercase">{eyebrow}</p>
        <h2 id={`${id}-heading`} className="text-2xl font-semibold tracking-tight text-balance sm:text-3xl">{title}</h2>
        {intro ? <div className="space-y-3 text-base leading-7 text-muted-foreground">{intro}</div> : null}
      </div>
      {children}
    </section>
  );
}

function Figure({ children, caption, className }: { children: ReactNode; caption?: string; className?: string }) {
  return (
    <figure className={cn('min-w-0 rounded-xl border bg-background p-4 sm:p-6', className)}>
      {/* On narrow screens the drawing keeps a legible size and scrolls sideways instead of shrinking its labels. */}
      <div className="overflow-x-auto">
        <div className="min-w-[30rem]">{children}</div>
      </div>
      <figcaption className="mt-3 text-xs text-muted-foreground">{caption ?? 'Illustration of the design, not a measurement of a real run.'}</figcaption>
    </figure>
  );
}

export function HomePage() {
  const state = useCatalog();
  const catalog = state.status === 'ready' ? state.catalog : undefined;
  const stats = useMemo(() => (catalog ? homeStats(catalog) : undefined), [catalog]);
  const [playing, setPlaying] = useState(() => !prefersReducedMotion());
  const motion = useMemo(() => ({ playing, setPlaying }), [playing]);

  if (!stats) return null;

  return (
    <MotionContext.Provider value={motion}>
      <div className="mw-home space-y-24" data-motion={playing ? 'playing' : 'paused'} data-testid="home-page">
        <Hero stats={stats} />
        <SectionNav playing={playing} onToggle={() => setPlaying((value) => !value)} />
        <WhatSection stats={stats} />
        <AudienceSection />
        <HowSection />
        <PerformanceSection />
        <MeasuredSection />
        <EvidenceSection stats={stats} />
        <StartSection />
        <GlossarySection />
      </div>
    </MotionContext.Provider>
  );
}

// ---------------------------------------------------------------------------

function Hero({ stats }: { stats: HomeStats }) {
  return (
    <section aria-labelledby="home-title" className="mw-hero-panel -mt-2 overflow-hidden rounded-2xl border px-6 py-10 sm:px-10 lg:py-14">
      <div className="grid grid-cols-1 items-center gap-10 lg:grid-cols-[minmax(0,1.05fr)_minmax(0,1fr)]">
        <div className="space-y-6">
          <p className="font-mono text-xs text-muted-foreground">
            Project Moonwater · catalog snapshot <span className="text-foreground">{stats.snapshotId}</span>
          </p>
          <h1 id="home-title" className="text-4xl leading-[1.1] font-semibold tracking-tight text-balance sm:text-5xl">
            Small, readable bioinformatics tools that run <span className="mw-accent-text">wherever your data lives</span>.
          </h1>
          <p className="max-w-xl text-base leading-7 text-muted-foreground sm:text-lg sm:leading-8">
            Moonwater is a library of {stats.toolCount} focused tools for everyday genomics file work: checking, filtering, converting and
            summarising FASTQ, BAM, VCF, BED and GFF files. Each tool is short enough to read, publishes a contract that says exactly what it
            does, and runs the same way on a laptop, a cluster, or entirely inside a browser tab.
          </p>
          <div className="flex flex-wrap items-center gap-3">
            <Button asChild size="lg">
              <Link to="/tools">
                Browse the tools <ArrowRight aria-hidden="true" />
              </Link>
            </Button>
            <Button asChild size="lg" variant="outline">
              <Link to="/recipes">Explore recipes</Link>
            </Button>
            <Button asChild size="lg" variant="ghost">
              <a href="#performance">
                How it stays fast <ArrowDown aria-hidden="true" />
              </a>
            </Button>
          </div>
          <ul aria-label="At a glance" className="flex flex-wrap gap-2">
            <li><Badge variant="outline">{stats.toolCount} tools · {stats.domains.length} domains</Badge></li>
            <li><Badge variant="outline">{stats.recipeCount} curated recipes</Badge></li>
            <li><Badge variant="outline">no network access, no uploads</Badge></li>
            <li><Badge variant="outline">MIT OR Apache-2.0</Badge></li>
            <li>
              <Link to="/about/validation" className="rounded-md outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50">
                <Badge variant="muted" className="w-auto justify-start whitespace-normal text-left">scientific validation: not provided · what this means</Badge>
              </Link>
            </li>
          </ul>
        </div>
        <div className="rounded-xl border bg-background/70 p-4 backdrop-blur-sm sm:p-6">
          <HeroFlow />
        </div>
      </div>
    </section>
  );
}

function SectionNav({ playing, onToggle }: { playing: boolean; onToggle: () => void }) {
  return (
    <div className="sticky top-14 z-20 -mx-4 -mt-16 border-b bg-background/90 px-4 backdrop-blur supports-[backdrop-filter]:bg-background/75 lg:-mx-10 lg:px-10">
      <div className="flex items-center gap-3 py-2">
        <nav aria-label="On this page" className="-mx-1 flex min-w-0 flex-1 items-center gap-1 overflow-x-auto [scrollbar-width:none] [&::-webkit-scrollbar]:hidden">
          {SECTIONS.map((section) => (
            <a key={section.id} href={`#${section.id}`} className="shrink-0 rounded-md px-2.5 py-1.5 text-sm whitespace-nowrap text-muted-foreground transition-colors hover:bg-accent hover:text-foreground">
              {section.label}
            </a>
          ))}
        </nav>
        <Button type="button" variant="outline" size="sm" aria-pressed={!playing} onClick={onToggle} className="shrink-0">
          {playing ? <Pause aria-hidden="true" /> : <Play aria-hidden="true" />}
          <span className="sr-only sm:not-sr-only">{playing ? 'Pause animations' : 'Play animations'}</span>
        </Button>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------

const PILLARS = [
  {
    title: 'Read it, copy it, own it',
    body: 'Each tool does one job, such as counting k-mers or checking that paired reads still match, in a short Rust source file with no hidden dependency tree. Read every line, use it as is, or copy it into your own project.',
  },
  {
    title: 'The same code everywhere',
    body: 'One implementation runs as a command-line program, a Python package, a JavaScript and WebAssembly module, or a step in your workflow engine. Nothing is rewritten per platform, so results do not quietly drift between them.',
  },
  {
    title: 'Explicit about what it does',
    body: 'Every tool publishes a contract: accepted inputs, every parameter and default, how edge cases are handled, and how errors are reported. Runs can produce a fingerprinted receipt so anyone can check which tool, settings and inputs produced a result.',
  },
];

const NOT_LIST = [
  ['Not a workflow manager.', 'It plugs into Nextflow, Snakemake, WDL or your own scripts.'],
  ['Not a hosted service.', 'Nothing is uploaded and there are no accounts. Tools have no network access at all.'],
  ['Not a replacement for samtools, bcftools, bedtools or seqkit.', 'It complements them and is tested against them.'],
  ['Not clinically validated.', 'Tools agree with reference implementations on tested cases. Biological or clinical accuracy is not claimed.'],
];

function WhatSection({ stats }: { stats: HomeStats }) {
  return (
    <Section
      id="what"
      eyebrow="What it is"
      title="A toolkit of small, inspectable parts, not a black box"
      intro={
        <p>
          Sequencing projects spend a surprising amount of effort on plumbing: parsing formats, converting between them, checking files are
          sane, and gluing steps together. Moonwater supplies that plumbing as small, independent tools, so you can spend your time on the
          biology and the methods instead.
        </p>
      }
    >
      <div className="grid gap-4 md:grid-cols-3">
        {PILLARS.map((pillar, index) => (
          <div key={pillar.title} className="rounded-xl border bg-background p-5">
            <p className="mw-accent-text font-mono text-xs">0{index + 1}</p>
            <h3 className="mt-2 text-base font-semibold">{pillar.title}</h3>
            <p className="mt-2 text-sm leading-6 text-muted-foreground">{pillar.body}</p>
          </div>
        ))}
      </div>
      <div className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]">
        <div className="space-y-3">
          <h3 className="text-sm font-semibold">Tools by domain</h3>
          <ul className="flex flex-wrap gap-2" aria-label="Tool domains">
            {stats.domains.map((domain) => (
              <li key={domain.id}>
                <Link
                  to={`/tools?domain=${encodeURIComponent(domain.id)}`}
                  className="inline-flex items-center gap-2 rounded-lg border bg-background px-3 py-1.5 text-sm transition-colors hover:bg-accent"
                >
                  {domain.label}
                  <span className="font-mono text-xs text-muted-foreground">{domain.count}</span>
                </Link>
              </li>
            ))}
          </ul>
          <p className="text-sm text-muted-foreground">
            Sequences and reads, genomic intervals, variants, gene annotations, alignments, privacy redaction, format conversion, and a small
            model runner. All counts come from the published catalog snapshot.
          </p>
        </div>
        <div className="rounded-xl border bg-muted/30 p-5">
          <h3 className="text-sm font-semibold">What Moonwater is not</h3>
          <ul className="mt-3 space-y-2.5 text-sm leading-6">
            {NOT_LIST.map(([head, rest]) => (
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

function AudienceSection() {
  return (
    <Section
      id="who"
      eyebrow="Who it’s for"
      title="Built for people who work with sequencing data"
      intro={<p>You do not need to be a software engineer to use Moonwater, but engineers will find it easy to build on.</p>}
    >
      <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
        {AUDIENCES.map((audience) => (
          <div key={audience.title} className="flex flex-col rounded-xl border bg-background p-5">
            <h3 className="text-base font-semibold">{audience.title}</h3>
            <p className="mt-2 flex-1 text-sm leading-6 text-muted-foreground"><Prose text={audience.body} /></p>
            <p className="mt-4 border-t pt-3 text-xs leading-5 text-foreground/80">{audience.entry}</p>
          </div>
        ))}
        <div className="flex flex-col justify-center rounded-xl border border-dashed p-5 text-sm leading-6 text-muted-foreground">
          <p>
            Not sure where to start? Open any tool in the <TextLink to="/tools">catalog</TextLink> and press <span className="font-medium text-foreground">Run example</span>.
            It runs on a small sample file, locally in your browser.
          </p>
        </div>
      </div>
    </Section>
  );
}

function HowSection() {
  return (
    <Section
      id="how"
      eyebrow="How it fits together"
      title="Tools, recipes, and many ways in"
      intro={
        <p>
          A <span className="font-medium text-foreground">tool</span> does one job. A <span className="font-medium text-foreground">recipe</span> is a saved,
          version-pinned chain of tools, for example “filter reads, then compute read statistics, quality and k-mer counts in one pass”. Both
          are written once in Rust and then built for every place you might want to run them.
        </p>
      }
    >
      <div className="grid grid-cols-1 items-center gap-8 lg:grid-cols-[minmax(0,1.2fr)_minmax(0,1fr)]">
        <Figure>
          <OneSourceAnim />
        </Figure>
        <div className="space-y-4 text-sm leading-6 text-muted-foreground">
          <p>
            Because there is one implementation, the command-line tool and the in-browser workbench produce byte-for-byte identical output and
            identical receipts for the same inputs and settings. The catalog checks every browser module against independently produced
            expected outputs when it is published.
          </p>
          <p>
            The <TextLink to="/recipes/composer">Recipe Composer</TextLink> lets you connect compatible tools visually, check that their inputs and
            outputs fit, run the result on sample data in your browser, and export it as a recipe file or a command to compile it.
          </p>
          <p>
            A structurally valid recipe is not automatically a scientifically validated workflow; the catalog keeps those two ideas separate.
          </p>
        </div>
      </div>
    </Section>
  );
}

// ---------------------------------------------------------------------------

function EvidenceLinks({ links }: { links: EvidenceLink[] }) {
  return (
    <ul className="flex flex-wrap gap-x-4 gap-y-1.5 text-sm">
      {links.map((link) => (
        <li key={link.label}>
          <TextLink to={link.to} href={link.href}>{link.label}</TextLink>
        </li>
      ))}
    </ul>
  );
}

function TechniquePanel({ technique, index, onNext }: { technique: Technique; index: number; onNext?: () => void }) {
  const next = TECHNIQUES[index + 1];
  return (
    <article className="space-y-6" aria-labelledby={`technique-${technique.id}`}>
      <header className="space-y-2">
        <div className="flex flex-wrap items-center gap-2">
          <span className="mw-accent-text font-mono text-xs">{String(index + 1).padStart(2, '0')} / {String(TECHNIQUES.length).padStart(2, '0')}</span>
          <Badge variant={technique.status.kind === 'preview' ? 'warning' : 'success'}>{technique.status.label}</Badge>
        </div>
        <h3 id={`technique-${technique.id}`} className="text-xl font-semibold tracking-tight">{technique.title}</h3>
        <p className="max-w-3xl text-base leading-7 text-muted-foreground">{technique.idea}</p>
      </header>
      <Figure>{TECHNIQUE_ANIMATIONS[technique.id]?.()}</Figure>
      <div className="grid gap-6 lg:grid-cols-2">
        <div className="space-y-4">
          <div>
            <h4 className="text-sm font-semibold">Think of it like this</h4>
            <p className="mt-1.5 text-sm leading-6 text-muted-foreground">{technique.analogy}</p>
          </div>
          <div>
            <h4 className="text-sm font-semibold">What it buys you</h4>
            <ul className="mt-1.5 list-disc space-y-1.5 pl-5 text-sm leading-6 text-muted-foreground marker:text-border">
              {technique.benefits.map((benefit) => <li key={benefit}>{benefit}</li>)}
            </ul>
          </div>
        </div>
        <div className="space-y-4 rounded-xl border bg-muted/30 p-5">
          <div>
            <h4 className="text-sm font-semibold">In technical terms</h4>
            <div className="mt-1.5 space-y-2 text-sm leading-6 text-muted-foreground">
              {technique.technical.map((paragraph) => <p key={paragraph}><Prose text={paragraph} /></p>)}
            </div>
          </div>
          <div>
            <h4 className="text-sm font-semibold">Limits</h4>
            <div className="mt-1.5 space-y-2 text-sm leading-6 text-muted-foreground">
              {technique.limits.map((limit) => <p key={limit}><Prose text={limit} /></p>)}
            </div>
          </div>
          <div>
            <h4 className="mb-1.5 text-sm font-semibold">Read the decision</h4>
            <EvidenceLinks links={technique.evidence} />
          </div>
        </div>
      </div>
      {next && onNext ? (
        <div className="flex justify-end">
          <Button type="button" variant="ghost" onClick={onNext}>
            Next: {next.short} <ArrowRight aria-hidden="true" />
          </Button>
        </div>
      ) : null}
    </article>
  );
}

function PerformanceSection() {
  const [params, setParams] = useSearchParams();
  const requested = params.get('topic');
  const active = TECHNIQUES.some((technique) => technique.id === requested) ? (requested as string) : TECHNIQUES[0].id;

  function select(id: string) {
    const next = new URLSearchParams(params);
    next.set('topic', id);
    setParams(next, { replace: true, preventScrollReset: true });
  }

  return (
    <Section
      id="performance"
      eyebrow="Under the hood"
      title="Fast and light by design"
      intro={
        <>
          <p>
            Genomics files are big: often bigger than a computer’s memory, and much bigger than what a browser tab is allowed to use.
            Moonwater’s speed comes less from clever tricks than from a few deliberate choices that avoid unnecessary work. Don’t load what you
            can stream. Don’t read twice what you can read once. Don’t let parallel helpers change the answer.
          </p>
          <p className="text-sm">
            Each idea below has a plain-language picture and the precise technical version side by side. Numbers are either design constants,
            labelled as such, or measurements whose conditions are stated in the next section.
          </p>
        </>
      }
    >
      <Tabs value={active} onValueChange={select} orientation="vertical" className="gap-6 lg:grid lg:grid-cols-[15rem_minmax(0,1fr)] lg:items-start">
        <TabsList aria-label="Performance techniques" className="grid h-auto w-full grid-cols-2 gap-1 bg-transparent p-0 sm:grid-cols-4 lg:sticky lg:top-32 lg:grid-cols-1">
          {TECHNIQUES.map((technique, index) => (
            <TabsTrigger
              key={technique.id}
              value={technique.id}
              className="h-auto justify-start gap-2 rounded-lg border-border/0 px-3 py-2 text-left whitespace-normal data-[state=active]:border-border data-[state=active]:bg-muted/40 data-[state=active]:shadow-none"
            >
              <span className="mw-accent-text font-mono text-xs">{String(index + 1).padStart(2, '0')}</span>
              <span>{technique.short}</span>
            </TabsTrigger>
          ))}
        </TabsList>
        {TECHNIQUES.map((technique, index) => (
          <TabsContent key={technique.id} value={technique.id} className="min-w-0">
            <TechniquePanel technique={technique} index={index} onNext={TECHNIQUES[index + 1] ? () => select(TECHNIQUES[index + 1].id) : undefined} />
          </TabsContent>
        ))}
      </Tabs>
    </Section>
  );
}

// ---------------------------------------------------------------------------

function TimingCell({ timing, faster }: { timing: Timing; faster: boolean }) {
  return (
    <TableCell className="text-right align-top">
      <span className={cn('font-mono tabular-nums', faster ? 'font-semibold text-foreground' : 'text-muted-foreground')}>{timing.medianMs} ms</span>
      <span className="block font-mono text-[0.7rem] text-muted-foreground tabular-nums">IQR {timing.iqrMs}</span>
    </TableCell>
  );
}

function fasterLabel(row: ComparisonRow, threads: '1' | '4'): string {
  const moon = Number((threads === '1' ? row.moonwater1 : row.moonwater4).medianMs);
  const ref = Number((threads === '1' ? row.reference1 : row.reference4).medianMs);
  return moon < ref ? 'Moonwater' : row.reference;
}

function MeasuredSection() {
  return (
    <Section
      id="measured"
      eyebrow="Measured"
      title="Measured, including where Moonwater is slower"
      intro={
        <p>
          These numbers come from one committed benchmark run. The inputs are small and so is the machine, so read them as a picture of how the
          design behaves rather than a general speed ranking. Lower is better; the faster result in each pair is in bold.
        </p>
      }
    >
      <dl className="grid gap-x-6 gap-y-2 rounded-xl border bg-muted/30 p-5 text-sm sm:grid-cols-[8rem_1fr]">
        {BENCHMARK_CONDITIONS.map(([term, value]) => (
          <div key={term} className="contents">
            <dt className="text-muted-foreground">{term}</dt>
            <dd>{value}</dd>
          </div>
        ))}
      </dl>

      <div className="space-y-3">
        <h3 className="text-base font-semibold">Format conversion and filtering, against the standard tools</h3>
        <div className="rounded-xl border">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Task</TableHead>
                <TableHead className="text-right">Input</TableHead>
                <TableHead className="text-right">Moonwater, 1 thread</TableHead>
                <TableHead className="text-right">Reference, 1 thread</TableHead>
                <TableHead className="text-right">Moonwater, 4 threads</TableHead>
                <TableHead className="text-right">Reference, 4 threads</TableHead>
                <TableHead>Faster</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {COMPARISON_ROWS.map((row) => {
                const fast1 = fasterLabel(row, '1');
                const fast4 = fasterLabel(row, '4');
                return (
                  <TableRow key={row.task}>
                    <TableCell className="align-top">
                      <span className="font-medium">{row.task}</span>
                      <span className="block text-xs text-muted-foreground">{row.detail} · vs {row.reference}</span>
                    </TableCell>
                    <TableCell className="text-right align-top font-mono tabular-nums">{row.inputMB} MB</TableCell>
                    <TimingCell timing={row.moonwater1} faster={fast1 === 'Moonwater'} />
                    <TimingCell timing={row.reference1} faster={fast1 !== 'Moonwater'} />
                    <TimingCell timing={row.moonwater4} faster={fast4 === 'Moonwater'} />
                    <TimingCell timing={row.reference4} faster={fast4 !== 'Moonwater'} />
                    <TableCell className="align-top text-xs leading-5">
                      1 thread: {fast1}
                      <br />4 threads: {fast4}
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </div>
        <ul className="list-disc space-y-1.5 pl-5 text-sm leading-6 text-muted-foreground marker:text-border">
          <li>On one thread, bcftools and samtools are faster than Moonwater at all three tasks.</li>
          <li>With four threads, Moonwater converts VCF to BCF and back faster than bcftools, but filters BAM files more slowly than samtools.</li>
          <li>
            On whole-genome-scale BAM files, htslib-based tools such as samtools remain the faster choice. Moonwater is aimed at targeted panels,
            in-browser checks and offline use; see the <TextLink href={githubBlobUrl(ECOSYSTEM_COMPARISON_PATH)}>ecosystem comparison</TextLink>.
          </li>
          <li>
            “4 threads” for the reference tools means <InlineCode>--threads 3</InlineCode> or <InlineCode>-@ 3</InlineCode>, three extra threads
            alongside the main one, as recorded. For Moonwater it is <InlineCode>--threads auto</InlineCode>, which used the machine’s 4 cores.
          </li>
        </ul>
      </div>

      <div className="space-y-3">
        <h3 className="text-base font-semibold">A compiled recipe versus the same recipe run by the full CLI</h3>
        <p className="max-w-3xl text-sm leading-6 text-muted-foreground">
          The <InlineCode>fastq-qc-bundle</InlineCode> recipe (filter, then read statistics, quality summary and k-mer counts) on a {COMPILED_INPUT_MB} MB FASTQ file. All three
          produced the same output fingerprint (SHA-256). Compile time is not included in the run time.
        </p>
        <div className="rounded-xl border">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>How it ran</TableHead>
                <TableHead className="text-right">Run time (median)</TableHead>
                <TableHead className="text-right">Program size</TableHead>
                <TableHead>Output</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {COMPILED_ROWS.map((row) => (
                <TableRow key={row.mode}>
                  <TableCell className="align-top">
                    <span className="font-medium">{row.mode}</span>
                    <span className="block text-xs text-muted-foreground"><Prose text={row.note} /></span>
                  </TableCell>
                  <TableCell className="text-right align-top">
                    <span className="font-mono tabular-nums">{row.medianMs} ms</span>
                    <span className="block font-mono text-[0.7rem] text-muted-foreground tabular-nums">IQR {row.iqrMs}</span>
                  </TableCell>
                  <TableCell className="text-right align-top font-mono tabular-nums">
                    {Math.round(Number(row.artifactKiB)).toLocaleString('en-US')} KiB
                  </TableCell>
                  <TableCell className="align-top text-sm">identical</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
        <ul className="list-disc space-y-1.5 pl-5 text-sm leading-6 text-muted-foreground marker:text-border">
          <li>
            The compiled native program is about one-fifteenth the size of the full CLI and had a lower median run time on this input, although
            the full CLI’s run times varied widely (IQR {COMPILED_ROWS[0].iqrMs} ms).
          </li>
          <li>
            On the smaller {QUICK_COMPILED.inputMB} MB input of the <TextLink href={githubBlobUrl(QUICK_BENCHMARK_RECORD_PATH)}>quick preset</TextLink>, it was slower:
            {' '}{QUICK_COMPILED.native.medianMs} ms against {QUICK_COMPILED.unfused.medianMs} ms. Compiling is not automatically faster.
          </li>
          <li>The WebAssembly (WASI) build is the smallest but ran nearly six times slower than the native one here.</li>
          <li>
            Peak memory is left out on purpose: in this run it is dominated by a roughly 9 MiB floor from the measurement harness, so it would not
            show real differences.
          </li>
        </ul>
      </div>

      <p className="text-sm text-muted-foreground">
        Full record, method and every other workload: <TextLink href={githubBlobUrl(BENCHMARK_RECORD_PATH)}>{BENCHMARK_RECORD_PATH}</TextLink>. Single-tool
        benchmarks are on each tool’s Benchmarks tab, with their own machine and settings.
      </p>
    </Section>
  );
}

// ---------------------------------------------------------------------------

function EvidenceSection({ stats }: { stats: HomeStats }) {
  const cards = [
    {
      title: 'Checked against the tools you know',
      body: `Differential tests compare Moonwater with ${DIFFERENTIAL_REFERENCES.join(', ')} on synthetic and public data, alongside a gauntlet of deliberately malformed “ugly” files.`,
      link: { label: 'Differential evidence', to: '/about/validation/differential' },
    },
    {
      title: 'Specifications proven by machine',
      body: `${FORMAL_THEOREM_COUNT} headline theorems in the Lean 4 proof assistant cover rules such as interval merging, parallel merge order, recipe wave planning and BGZF round trips. They prove the specifications, not the Rust code itself.`,
      link: { label: 'Browse the proofs', to: '/about/validation/formal' },
    },
    {
      title: 'Receipts anyone can re-check',
      body: 'A receipt records SHA-256 fingerprints of the inputs, tool versions, scientific settings and outputs. The command line and the browser produce identical receipts, and they can be verified offline.',
      link: { label: 'ADR-0008 receipts', to: '/about/decisions/0008-self-certifying-provenance-receipts' },
    },
    {
      title: 'Honest labels',
      body: `${stats.validationNotProvided} of ${stats.validationSubjects} tools and recipes in this snapshot are marked scientific validation “not provided”. Moonwater shows agreement with reference behaviour on tested cases; fitness for a particular assay or clinical decision belongs to the lab or study.`,
      link: { label: 'What each label means', to: '/about/validation' },
    },
  ];
  return (
    <Section
      id="evidence"
      eyebrow="Evidence"
      title="Trust, but verify"
      intro={<p>Every claim on this page links to its evidence. Here is what that evidence is, and what it is not.</p>}
    >
      <div className="grid items-start gap-8 lg:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]">
        <Figure caption="Illustration of the receipt design. Fingerprint patterns are decorative, not real hashes.">
          <ReceiptAnim />
        </Figure>
        <div className="grid gap-4 sm:grid-cols-2">
          {cards.map((card) => (
            <div key={card.title} className="flex flex-col rounded-xl border bg-background p-5">
              <h3 className="text-sm font-semibold">{card.title}</h3>
              <p className="mt-2 flex-1 text-sm leading-6 text-muted-foreground">{card.body}</p>
              <p className="mt-3 text-sm">
                <TextLink to={card.link.to}>{card.link.label}</TextLink>
              </p>
            </div>
          ))}
        </div>
      </div>
      {stats.browserModules ? (
        <p className="text-sm text-muted-foreground">
          This snapshot ships {stats.browserModules.count} browser modules from {formatKiB(stats.browserModules.minBytes)} to {formatKiB(stats.browserModules.maxBytes)} each,
          every one checked against its published hash before it runs.
        </p>
      ) : null}
    </Section>
  );
}

const START_OPTIONS: Array<{ title: string; body: string; command?: string; link: EvidenceLink }> = [
  {
    title: 'In your browser',
    body: 'Open any tool and press Run example. It runs locally on a small sample file, with nothing to install.',
    link: { label: 'Browse the tools', to: '/tools' },
  },
  {
    title: 'Command line',
    body: 'One binary with every tool and recipe. The installer verifies release checksums.',
    command: 'curl -fsSL https://github.com/gmAnthony/Moonwater/releases/latest/download/install.sh | bash',
    link: { label: 'Releases and SHA256SUMS', href: GITHUB_RELEASES_URL },
  },
  {
    title: 'Python',
    body: 'Typed, standard-library-only client that bundles the command-line binary.',
    command: 'pip install moonwater',
    link: { label: 'moonwater on PyPI', href: PYPI_MOONWATER_URL },
  },
  {
    title: 'JavaScript and web apps',
    body: 'Embed the streaming WebAssembly tools in your own zero-upload browser or Node.js app.',
    command: 'npm install @moonwater/wasm',
    link: { label: '@moonwater/wasm on npm', href: NPM_WASM_URL },
  },
  {
    title: 'Copy the source',
    body: 'Every tool page has a Source tab with the exact implementation and a provenance header, ready to paste into your project.',
    link: { label: 'Pick a tool', to: '/tools' },
  },
  {
    title: 'Workflow engines',
    body: 'Pre-flight QC modules for Nextflow, Snakemake and WDL, plus a GitHub Action.',
    link: { label: 'Workflow modules', href: WORKFLOW_MODULES_URL },
  },
];

function StartSection() {
  return (
    <Section id="start" eyebrow="Get started" title="Pick the door that suits you">
      <div className="grid gap-4 md:grid-cols-2 lg:grid-cols-3">
        {START_OPTIONS.map((option) => (
          <div key={option.title} className="flex min-w-0 flex-col rounded-xl border bg-background p-5">
            <h3 className="text-base font-semibold">{option.title}</h3>
            <p className="mt-2 text-sm leading-6 text-muted-foreground">{option.body}</p>
            {option.command ? <CodeBlock className="mt-3 p-3 text-xs">{option.command}</CodeBlock> : null}
            <p className="mt-auto pt-4 text-sm">
              <TextLink to={option.link.to} href={option.link.href}>{option.link.label}</TextLink>
            </p>
          </div>
        ))}
      </div>
    </Section>
  );
}

function GlossarySection() {
  return (
    <Section id="glossary" eyebrow="Glossary" title="Words used on this page">
      <dl className="grid gap-x-8 gap-y-4 sm:grid-cols-2 lg:grid-cols-3">
        {GLOSSARY.map((entry) => (
          <div key={entry.term}>
            <dt className="text-sm font-semibold">{entry.term}</dt>
            <dd className="mt-1 text-sm leading-6 text-muted-foreground">{entry.definition}</dd>
          </div>
        ))}
      </dl>
    </Section>
  );
}
