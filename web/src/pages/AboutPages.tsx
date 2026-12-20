import type { ReactNode } from 'react';
import { Link, useParams } from 'react-router';
import constitutionSource from '../../../CONSTITUTION.md?raw';
import differentialSource from '../../../docs/differential-characterization.md?raw';
import forAgentsSource from '../../../docs/for-agents.md?raw';
import formalVerificationSource from '../../../docs/formal-verification.md?raw';
import roadmapSource from '../../../docs/roadmap.md?raw';
import { ArrowRight, CheckCircle2, Compass, ExternalLink, FileCheck2, FlaskConical, Milestone, Rocket, ShieldAlert, ShieldCheck } from 'lucide-react';
import { useCatalog } from '../catalog/catalog-context.ts';
import { CodeBlock, InlineCode, PageHeader, SectionHeading, StatusBadge } from '../components/design.tsx';
import { FormalProofTabs } from '../components/FormalProofViewer.tsx';
import { Markdown } from '../components/Markdown.tsx';
import { extractHeadings } from '../components/markdown-helpers.ts';
import { Badge } from '../components/ui/badge.tsx';
import { Button } from '../components/ui/button.tsx';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '../components/ui/card.tsx';
import { Empty, EmptyDescription, EmptyTitle } from '../components/ui/empty.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';
import {
  GITHUB_CI_WORKFLOW_URL,
  GITHUB_FORMAL_WORKFLOW_URL,
  GITHUB_RELEASES_URL,
  GITHUB_REPO_URL,
  SHARED_FORMAT_CRATES,
  githubBlobUrl,
  githubTreeUrl,
} from '../lib/links.ts';
import { testedBrowsers } from '../workbench/policy.ts';
import { DECISIONS, findDecision } from './decisions.ts';
import { ROADMAP_HORIZONS, USABLE_TODAY_WEDGES, graduationMetaForTool } from './roadmapTracks.ts';
import { STANDARDS_TRACEABILITY, VERIFICATION_COUNTS } from './verificationProfiles.ts';

function Prose({ children }: { children: ReactNode }) {
  return <div className="max-w-3xl space-y-4 text-[0.9375rem] leading-7 text-foreground/90">{children}</div>;
}

function DocumentToc({
  source,
  extraSections = [],
}: {
  source: string;
  extraSections?: ReadonlyArray<{ id: string; text: string }>;
}) {
  const sections = [
    ...extractHeadings(source).filter((heading) => heading.level === 2),
    ...extraSections,
  ];
  if (sections.length === 0) return null;
  return (
    <nav aria-label="On this page" className="max-w-3xl rounded-lg border bg-muted/30 p-4">
      <p className="mb-2 text-xs font-medium uppercase tracking-wide text-muted-foreground">On this page</p>
      <ul className="grid gap-1.5 text-sm sm:grid-cols-2">
        {sections.map((section) => (
          <li key={section.id}>
            <a
              href={`#${section.id}`}
              className="text-muted-foreground underline-offset-4 transition-colors hover:text-foreground hover:underline"
            >
              {section.text}
            </a>
          </li>
        ))}
      </ul>
    </nav>
  );
}

export function AgentsAboutPage() {
  return (
    <article className="space-y-8">
      <PageHeader
        title="For AI Agents"
        description="Zero-clone machine-readable discovery (/llms.txt, /catalog/snapshot.json), deterministic CLI & DAG recipe authoring, @moonwater/wasm browser embedding, and Error Contract v2 recovery."
      />
      <DocumentToc source={forAgentsSource} />
      <Markdown source={forAgentsSource} variant="article" docDir="docs" skipFirstH1 />
    </article>
  );
}

export function RoadmapAboutPage() {
  const catalogState = useCatalog();
  const catalog = catalogState.status === 'ready' ? catalogState.catalog : undefined;
  const moonwaterTools = catalog
    ? catalog.snapshot.tools.filter((tool) => tool.ref.id.startsWith('moonwater.'))
    : [];
  const frozenToolsCount = moonwaterTools.filter((tool) => !tool.ref.version.startsWith('0.')).length;
  const burnInTools = moonwaterTools
    .filter((tool) => tool.ref.version.startsWith('0.'))
    .sort((a, b) => a.ref.id.localeCompare(b.ref.id));
  const burnInRecipes = catalog
    ? catalog.documents.recipes
        .filter((recipe) => recipe.ref.id.startsWith('moonwater.') && recipe.ref.version.startsWith('0.'))
        .sort((a, b) => a.ref.id.localeCompare(b.ref.id))
    : [];

  return (
    <article className="space-y-10">
      <PageHeader
        title="Roadmap"
        description="What you can run locally today, the active goals we are working toward (tracked as GitHub issues and milestones), contract graduation status, and the explicit boundaries keeping Moonwater focused."
      />

      <div
        data-testid="roadmap-posture-callout"
        className="max-w-4xl rounded-lg border bg-muted/30 p-4 text-sm leading-6 text-foreground/90"
      >
        <p className="flex flex-wrap items-center gap-2 font-medium text-foreground">
          <Compass className="size-4 text-muted-foreground" />
          <span>Strategic Focus: Last-Mile Usefulness Over Tool Sprawl</span>
          <StatusBadge kind="pass">42/42 Frozen at 1.0.0</StatusBadge>
        </p>
        <p className="mt-1.5 text-muted-foreground">
          With{' '}
          <strong className="font-medium text-foreground">
            {moonwaterTools.length || VERIFICATION_COUNTS.totalTools} microtools
          </strong>{' '}
          and <strong className="font-medium text-foreground">16/16 curated recipes</strong> frozen at{' '}
          <InlineCode>1.0.0</InlineCode> ({frozenToolsCount || VERIFICATION_COUNTS.releasedTools} released,{' '}
          {burnInTools.length} experimental) under <InlineCode>ADR-0015</InlineCode>,{' '}
          <InlineCode>ADR-0023</InlineCode>, and <InlineCode>ADR-0024</InlineCode>, Moonwater&apos;s deterministic
          plumbing surface across sequence, intervals, liftover, variants, annotations, BAM alignments, privacy
          redaction, and frozen-model MLP inference is complete. New tool-domain expansion remains paused while
          shipping <strong className="font-medium text-foreground">1-command installation</strong>,{' '}
          <strong className="font-medium text-foreground">browser OPFS checkpoints &amp; disk sinks</strong>, and{' '}
          <strong className="font-medium text-foreground">offline compiled recipes &amp; MCP tooling</strong>.
        </p>
      </div>

      <section aria-labelledby="roadmap-usable-today-heading" className="max-w-4xl space-y-4">
        <div className="space-y-1">
          <SectionHeading id="roadmap-usable-today-heading" className="flex items-center gap-2">
            <Rocket className="size-4 text-muted-foreground" />
            Ready to Use Today — Zero-Upload Local Workflows
          </SectionHeading>
          <p className="text-sm text-muted-foreground">
            Run directly in your browser on local files (<InlineCode>File.slice()</InlineCode> streaming, zero network
            uploads) or via the native CLI, Python SDK, and signed OCI images.
          </p>
        </div>
        <div data-testid="roadmap-usable-today" className="grid gap-4 md:grid-cols-2">
          {USABLE_TODAY_WEDGES.map((wedge) => (
            <Card key={wedge.id} className="gap-3 shadow-none">
              <CardHeader className="pb-0">
                <div className="flex items-center justify-between gap-2">
                  <span className="font-mono text-xs text-muted-foreground">{wedge.audience}</span>
                  <StatusBadge kind="pass">Runnable now</StatusBadge>
                </div>
                <CardTitle className="text-base">{wedge.title}</CardTitle>
              </CardHeader>
              <CardContent className="flex flex-1 flex-col justify-between gap-3 text-sm text-muted-foreground">
                <p>{wedge.description}</p>
                <div className="flex flex-wrap items-center gap-3 pt-1 text-xs">
                  <Link
                    to={wedge.primaryHref}
                    className="inline-flex items-center gap-1 font-medium text-foreground underline underline-offset-4"
                  >
                    {wedge.primaryLabel}
                    <ArrowRight className="size-3.5" />
                  </Link>
                  {wedge.secondaryHref && wedge.secondaryLabel ? (
                    <Link
                      to={wedge.secondaryHref}
                      className="font-mono text-muted-foreground underline decoration-border underline-offset-4 hover:text-foreground"
                    >
                      {wedge.secondaryLabel}
                    </Link>
                  ) : null}
                </div>
              </CardContent>
            </Card>
          ))}
        </div>
      </section>

      <section aria-labelledby="roadmap-schedule-overview-heading" className="max-w-4xl space-y-4">
        <div className="space-y-1">
          <SectionHeading id="roadmap-schedule-overview-heading" className="flex items-center gap-2">
            <Milestone className="size-4 text-muted-foreground" />
            Active Goals
          </SectionHeading>
          <p className="text-sm text-muted-foreground">
            Larger outcomes with measurable exit criteria. Individual work items are tracked as{' '}
            <a
              href="https://github.com/gmAnthony/Moonwater/issues"
              className="text-foreground underline underline-offset-4"
            >
              GitHub issues
            </a>{' '}
            grouped by milestone; shipped history lives in the changelog.
          </p>
        </div>
        <div data-testid="roadmap-horizons" className="grid gap-4 md:grid-cols-2">
          {ROADMAP_HORIZONS.map((track) => (
            <Card
              key={track.id}
              className={
                track.statusKind === 'skip'
                  ? 'gap-3 border-dashed bg-muted/20 shadow-none'
                  : 'gap-3 shadow-none'
              }
            >
              <CardHeader className="pb-0">
                <div className="flex items-center justify-between gap-2">
                  <span className="font-mono text-xs text-muted-foreground">{track.eyebrow}</span>
                  <StatusBadge kind={track.statusKind}>{track.statusLabel}</StatusBadge>
                </div>
                <CardTitle className="text-base">{track.title}</CardTitle>
                <CardDescription>{track.summary}</CardDescription>
              </CardHeader>
              <CardContent className="flex flex-1 flex-col justify-between gap-3 text-sm text-muted-foreground">
                <div className="space-y-2">
                  <p className="text-xs">
                    <span className="font-medium text-foreground">Scope rule:</span> {track.sprawlPolicy}
                  </p>
                  <ul className="list-disc space-y-1 pl-4 text-xs leading-5">
                    {track.highlights.map((item) => (
                      <li key={item}>{item}</li>
                    ))}
                  </ul>
                </div>
                <div className="space-y-1.5 border-t pt-2.5 text-xs">
                  <p>
                    <span className="font-medium text-foreground">Exit gate:</span> {track.exitCriterion}
                  </p>
                  <div className="flex flex-wrap items-center gap-3">
                    <a
                      href={track.anchor}
                      className="inline-flex items-center gap-1 font-medium text-foreground underline underline-offset-4"
                    >
                      Read {track.release}
                      <ArrowRight className="size-3" />
                    </a>
                    {track.trackerHref ? (
                      <a
                        href={track.trackerHref}
                        className="text-muted-foreground underline decoration-border underline-offset-4 hover:text-foreground"
                      >
                        Tracked issues
                      </a>
                    ) : null}
                  </div>
                </div>
              </CardContent>
            </Card>
          ))}
        </div>
      </section>

      {burnInTools.length > 0 ? (
        <section aria-labelledby="roadmap-graduation-heading" className="max-w-4xl space-y-4">
          <div className="space-y-1">
            <SectionHeading id="roadmap-graduation-heading">
              Live 0.1.0 → 1.0.0 Contract Graduation Queue ({burnInTools.length}{' '}
              {burnInTools.length === 1 ? 'Microtool' : 'Microtools'})
            </SectionHeading>
            <p className="text-sm text-muted-foreground">
              Derived live from the active catalog snapshot. Experimental <InlineCode>0.1.0</InlineCode> contracts ship
              with full unit, WASI/WASM, and reference oracle coverage, and freeze at <InlineCode>1.0.0</InlineCode>{' '}
              only after clearing real-world public corpus burn-in (Gate 5) and a maintainer graduation ADR (Gate 6).
              Every tool retains <InlineCode>scientificValidation: &quot;not-provided&quot;</InlineCode>.
            </p>
          </div>
          <div data-testid="roadmap-graduation-tracker" className="rounded-lg border">
            <Table>
              <caption className="sr-only">Experimental 0.1.0 tools awaiting 1.0.0 contract graduation</caption>
              <TableHeader>
                <TableRow className="hover:bg-transparent">
                  <TableHead>Tool</TableHead>
                  <TableHead>Scope</TableHead>
                  <TableHead>Governing ADR</TableHead>
                  <TableHead>Remaining burn-in gate before 1.0.0 freeze</TableHead>
                  <TableHead>Target</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {burnInTools.map((tool) => {
                  const meta = graduationMetaForTool(tool.ref.id);
                  return (
                    <TableRow key={`${tool.ref.id}@${tool.ref.version}`}>
                      <TableCell className="whitespace-nowrap">
                        <Link
                          to={`/tools/${tool.ref.id}/versions/${tool.ref.version}`}
                          className="font-mono text-xs font-medium text-foreground underline underline-offset-4"
                        >
                          {tool.ref.id.replace(/^moonwater\./, '')}
                        </Link>
                        <span className="ml-1.5 font-mono text-xs text-muted-foreground">@{tool.ref.version}</span>
                      </TableCell>
                      <TableCell className="whitespace-nowrap">
                        <Badge variant={meta.tier === 'Tier B' ? 'secondary' : 'outline'} className="font-mono text-xs font-normal">
                          {meta.tier}
                        </Badge>
                      </TableCell>
                      <TableCell className="whitespace-nowrap">
                        <Link
                          to={`/about/decisions/${meta.adrSlug}`}
                          className="font-mono text-xs text-foreground underline decoration-border underline-offset-4 hover:decoration-foreground"
                        >
                          {meta.adrId}
                        </Link>
                      </TableCell>
                      <TableCell className="max-w-md whitespace-normal text-xs text-muted-foreground">
                        {meta.remainingGate}
                      </TableCell>
                      <TableCell className="whitespace-nowrap font-mono text-xs">{meta.targetRelease}</TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          </div>
          {burnInRecipes.length > 0 ? (
            <p className="text-xs text-muted-foreground">
              Companion <InlineCode>0.1.0</InlineCode> curated recipes awaiting constituent tool graduation:{' '}
              {burnInRecipes.map((recipe, index) => (
                <span key={recipe.ref.id}>
                  {index > 0 ? ', ' : ''}
                  <Link
                    to={`/recipes/${recipe.ref.id}/versions/${recipe.ref.version}`}
                    className="font-mono text-foreground underline decoration-border underline-offset-4 hover:decoration-foreground"
                  >
                    {recipe.ref.id.replace(/^moonwater\./, '')}
                  </Link>
                </span>
              ))}
              .
            </p>
          ) : null}
        </section>
      ) : (
        <section aria-labelledby="roadmap-graduation-heading" className="max-w-4xl space-y-4">
          <div className="space-y-1">
            <SectionHeading id="roadmap-graduation-heading">
              Live 0.1.0 → 1.0.0 Contract Graduation Status
            </SectionHeading>
            <p className="text-sm text-muted-foreground">
              Derived live from the active catalog snapshot. Every tool retains{' '}
              <InlineCode>scientificValidation: &quot;not-provided&quot;</InlineCode>.
            </p>
          </div>
          <div
            data-testid="roadmap-graduation-tracker"
            className="flex flex-wrap items-center gap-2.5 rounded-lg border bg-muted/30 p-4 text-sm text-foreground/90"
          >
            <StatusBadge kind="pass">All frozen</StatusBadge>
            <span>
              All {moonwaterTools.length || VERIFICATION_COUNTS.totalTools} microtools are graduated and frozen at{' '}
              <InlineCode>1.0.0</InlineCode> (0 experimental 0.x tools remaining).
            </span>
          </div>
        </section>
      )}

      <DocumentToc source={roadmapSource} />
      <Markdown source={roadmapSource} variant="article" docDir="docs" skipFirstH1 />
    </article>
  );
}

export function DecisionsIndexPage() {
  return (
    <article className="space-y-8">
      <PageHeader
        title="Architecture Decisions"
        description="Recorded maintainer decisions governing licensing, zero-dependency boundaries, WASM ABIs, streaming pipes, deterministic threading, provenance receipts, and fan-out recipes."
      />
      <div className="max-w-3xl space-y-3">
        {DECISIONS.map((decision) => (
          <Link
            key={decision.slug}
            to={`/about/decisions/${decision.slug}`}
            className="block rounded-lg border p-4 transition-colors hover:bg-muted/40"
          >
            <div className="flex flex-wrap items-center gap-2">
              <span className="font-mono text-xs font-semibold text-foreground">{decision.id}</span>
              <Badge variant="secondary">{decision.statusShort}</Badge>
              {decision.date ? (
                <span className="font-mono text-xs text-muted-foreground">{decision.date}</span>
              ) : null}
            </div>
            <h2 className="mt-1.5 text-base font-semibold tracking-tight text-foreground">
              {decision.title.replaceAll('`', '')}
            </h2>
            {decision.scope ? (
              <p className="mt-1 text-xs leading-5 text-muted-foreground">
                Scope: {decision.scope.replaceAll('`', '')}
              </p>
            ) : null}
          </Link>
        ))}
      </div>
      <Prose>
        <p className="text-sm text-muted-foreground">
          All decisions are bound by the{' '}
          <Link to="/about/constitution" className="text-foreground underline underline-offset-4">
            Constitution
          </Link>{' '}
          and linked from the{' '}
          <Link to="/about/roadmap" className="text-foreground underline underline-offset-4">
            Roadmap
          </Link>
          .
        </p>
      </Prose>
    </article>
  );
}

export function DecisionDetailPage() {
  const { slug } = useParams();
  const decision = findDecision(slug);
  if (!decision) return <NotFoundPage />;
  return (
    <article className="space-y-8">
      <div className="space-y-3">
        <Link
          to="/about/decisions"
          className="inline-flex items-center text-sm text-muted-foreground underline-offset-4 transition-colors hover:text-foreground hover:underline"
        >
          ← All Architecture Decisions
        </Link>
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-mono text-xs font-semibold text-muted-foreground">{decision.id}</span>
          <Badge variant="secondary">{decision.statusShort}</Badge>
          {decision.date ? (
            <span className="font-mono text-xs text-muted-foreground">{decision.date}</span>
          ) : null}
        </div>
        <PageHeader title={decision.title.replaceAll('`', '')} />
      </div>
      <DocumentToc source={decision.source} />
      <Markdown source={decision.source} variant="article" docDir="docs/decisions" skipFirstH1 />
    </article>
  );
}

export function ConstitutionAboutPage() {
  return (
    <article className="space-y-8">
      <PageHeader
        title="Constitution"
        description="Project Moonwater's governing design policy: scientific honesty, portability, privacy, zero-dependency core defaults, and clear boundaries."
      />
      <DocumentToc source={constitutionSource} />
      <Markdown source={constitutionSource} variant="article" docDir="" skipFirstH1 />
    </article>
  );
}

export function DifferentialAboutPage() {
  return (
    <article className="space-y-8">
      <div className="space-y-3">
        <Link
          to="/about/validation"
          className="inline-flex items-center text-sm text-muted-foreground underline-offset-4 transition-colors hover:text-foreground hover:underline"
        >
          ← Validation Overview
        </Link>
        <PageHeader
          title="Differential Characterization Report"
          description="Live side-by-side comparison of Moonwater microtools against seqkit, bedtools, and bcftools—every exact agreement, every deliberate divergence, and known scope boundaries."
        />
      </div>
      <DocumentToc source={differentialSource} />
      <Markdown source={differentialSource} variant="article" docDir="docs" skipFirstH1 />
    </article>
  );
}

export function FormalVerificationAboutPage() {
  return (
    <article className="space-y-8">
      <div className="space-y-3">
        <Link
          to="/about/validation"
          className="inline-flex items-center text-sm text-muted-foreground underline-offset-4 transition-colors hover:text-foreground hover:underline"
        >
          ← Validation Overview
        </Link>
        <PageHeader
          title="Formal Verification Pilot (Lean 4)"
          description="Machine-checked Lean 4 specification proofs (zero external dependencies, zero sorry) covering half-open interval algebra, Tan et al. VCF normalization, and ADR-0006 parallel monoid reduction."
        />
      </div>
      <DocumentToc
        source={formalVerificationSource}
        extraSections={[{ id: 'inspectable-lean-4-proof-source', text: 'Inspectable Lean 4 Proof Source' }]}
      />
      <Markdown source={formalVerificationSource} variant="article" docDir="docs" skipFirstH1 />
      <section id="inspectable-lean-4-proof-source" className="scroll-mt-20 space-y-4">
        <h2 className="max-w-3xl border-b pb-2 pt-2 text-xl font-semibold tracking-tight text-foreground">
          Inspectable Lean 4 Proof Source
        </h2>
        <FormalProofTabs />
      </section>
    </article>
  );
}

export function ValidationAboutPage() {
  return (
    <article className="space-y-10">
      <PageHeader
        title="Validation & Standards"
        description="What Project Moonwater verifies across specifications, formal proofs, differential suites, and NIST cryptographic vectors—and where laboratory-owned clinical validation begins."
      />

      <div className="max-w-4xl rounded-lg border bg-muted/30 p-4 text-sm leading-6 text-foreground/90">
        <p className="font-medium text-foreground">Benchmarked ≠ Component-Verified ≠ Clinically Validated</p>
        <p className="mt-1 text-muted-foreground">
          Benchmarks measure speed and memory on a workload. Component verification checks whether each microtool obeys
          its written contract across inputs, thread counts, and native/WASM targets. Clinical or scientific validation is
          fitness for a specific assay or medical decision on real samples—and always belongs to the laboratory or study.
          Read more in the <Link to="/about/roadmap" className="text-foreground underline underline-offset-4">Roadmap</Link>,{' '}
          <Link to="/about/decisions" className="text-foreground underline underline-offset-4">Decisions</Link>, and{' '}
          <Link to="/about/constitution" className="text-foreground underline underline-offset-4">Constitution</Link>.
        </p>
      </div>

      <section aria-labelledby="validation-layers-heading" className="max-w-4xl space-y-4">
        <div className="space-y-1">
          <SectionHeading id="validation-layers-heading">Four-Layer Verification Stack</SectionHeading>
          <p className="text-sm text-muted-foreground">
            Layers 1 through 2b are shipped, reproducible, and automated by Project Moonwater. Layer 3 is strictly owned
            by the laboratory or clinical study.
          </p>
        </div>

        <div data-testid="validation-layers" className="grid gap-4 md:grid-cols-2">
          <Card className="gap-3 shadow-none">
            <CardHeader className="pb-0">
              <div className="flex items-center justify-between gap-2">
                <span className="font-mono text-xs text-muted-foreground">Layer 1 · Specifications</span>
                <StatusBadge kind="pass">Shipped</StatusBadge>
              </div>
              <CardTitle className="flex items-center gap-2 text-base">
                <FileCheck2 className="size-4 text-muted-foreground" />
                Format &amp; Algorithm Contracts
              </CardTitle>
              <CardDescription>
                {VERIFICATION_COUNTS.releasedTools}/{VERIFICATION_COUNTS.totalTools} frozen v1.0.0 microtools (
                {VERIFICATION_COUNTS.experimentalTools} experimental), each pinned to an explicit specification.
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-2 text-sm text-muted-foreground">
              <p>
                Implements published bioinformatics and wire standards: GA4GH <InlineCode>hts-specs</InlineCode> (SAMv1,
                VCF 4.x, BGZF, SAMtags <InlineCode>MM</InlineCode>/<InlineCode>ML</InlineCode>), IETF RFC 1951/1952,
                UCSC BED3+, Sequence Ontology GFF3/GTF2, Tan et al. (2015) Algorithm 1, and Mott quality trimming.
              </p>
              <p>
                Every scientific core crate enforces zero external dependencies, <InlineCode>#![forbid(unsafe_code)]</InlineCode>,
                and deterministic native/WASI/browser WASM parity (0 host imports).
              </p>
            </CardContent>
          </Card>

          <Card className="gap-3 shadow-none">
            <CardHeader className="pb-0">
              <div className="flex items-center justify-between gap-2">
                <span className="font-mono text-xs text-muted-foreground">Layer 2a · Proofs &amp; Crypto</span>
                <StatusBadge kind="pass">Verified</StatusBadge>
              </div>
              <CardTitle className="flex items-center gap-2 text-base">
                <ShieldCheck className="size-4 text-muted-foreground" />
                Formal Proofs &amp; NIST FIPS 180-4
              </CardTitle>
              <CardDescription>
                {VERIFICATION_COUNTS.leanTheorems} machine-checked Lean 4 theorems (zero <InlineCode>sorry</InlineCode>)
                plus NIST FIPS 180-4 &amp; SHAVS §6.4 SHA-256 verification.
              </CardDescription>
            </CardHeader>
            <CardContent className="flex flex-1 flex-col justify-between gap-3 text-sm text-muted-foreground">
              <p>
                Proves half-open interval algebra, Tan et al. VCF normalization haplotype preservation &amp; parsimony,
                ADR-0006 parallel reduction, and DAG staging across all valid inputs. Provenance receipt SHA-256 passes
                official NIST FIPS 180-4 vectors and 100,000-step SHAVS §6.4 Monte Carlo checkpoints across Rust CLI,{' '}
                <InlineCode>mlp-infer</InlineCode>, and <InlineCode>@moonwater/wasm</InlineCode>.
              </p>
              <div>
                <Link
                  to="/about/validation/formal"
                  className="inline-flex items-center gap-1.5 font-medium text-foreground underline underline-offset-4"
                >
                  Formal Verification Pilot (Lean 4)
                  <ArrowRight className="size-3.5" />
                </Link>
              </div>
            </CardContent>
          </Card>

          <Card className="gap-3 shadow-none">
            <CardHeader className="pb-0">
              <div className="flex items-center justify-between gap-2">
                <span className="font-mono text-xs text-muted-foreground">Layer 2b · Empirical &amp; IQ/OQ</span>
                <StatusBadge kind="pass">Automated</StatusBadge>
              </div>
              <CardTitle className="flex items-center gap-2 text-base">
                <FlaskConical className="size-4 text-muted-foreground" />
                Differential, Fuzzing &amp; Streaming Parity
              </CardTitle>
              <CardDescription>
                {VERIFICATION_COUNTS.differentialStressChecks}/{VERIFICATION_COUNTS.differentialStressChecks} stress
                checks, {VERIFICATION_COUNTS.differentialFuzzChecks}/{VERIFICATION_COUNTS.differentialFuzzChecks}{' '}
                differential fuzz checks, {VERIFICATION_COUNTS.streamingTools}-tool streaming invariance.
              </CardDescription>
            </CardHeader>
            <CardContent className="flex flex-1 flex-col justify-between gap-3 text-sm text-muted-foreground">
              <p>
                Characterized live against <InlineCode>seqkit</InlineCode>, <InlineCode>bedtools</InlineCode>,{' '}
                <InlineCode>bcftools</InlineCode>, <InlineCode>samtools</InlineCode>, <InlineCode>bgzip</InlineCode>, and{' '}
                <InlineCode>gzip</InlineCode>—recording both exact agreements and explicit contract divergences—plus{' '}
                {VERIFICATION_COUNTS.mlpEquivalenceSuites}/{VERIFICATION_COUNTS.mlpEquivalenceSuites} high-dimensional{' '}
                <InlineCode>mlp-infer</InlineCode> equivalence suites and 1 B–64 KiB streaming chunk-boundary invariance.
              </p>
              <div>
                <Link
                  to="/about/validation/differential"
                  className="inline-flex items-center gap-1.5 font-medium text-foreground underline underline-offset-4"
                >
                  Differential Characterization Report
                  <ArrowRight className="size-3.5" />
                </Link>
              </div>
            </CardContent>
          </Card>

          <Card className="gap-3 border-dashed bg-muted/20 shadow-none">
            <CardHeader className="pb-0">
              <div className="flex items-center justify-between gap-2">
                <span className="font-mono text-xs text-muted-foreground">Layer 3 · Clinical &amp; Biological PQ</span>
                <StatusBadge kind="warn">Not provided</StatusBadge>
              </div>
              <CardTitle className="flex items-center gap-2 text-base">
                <ShieldAlert className="size-4 text-muted-foreground" />
                Owned by the Laboratory / Study
              </CardTitle>
              <CardDescription>
                <InlineCode>scientificValidation: &quot;not-provided&quot;</InlineCode> across all catalog records.
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-2 text-sm text-muted-foreground">
              <p>
                Passing component goldens, Lean 4 proofs, or differential checks against community tools does{' '}
                <strong className="font-medium text-foreground">not</strong> establish biological accuracy or clinical
                suitability for a specific assay, sequencer chemistry, or patient cohort.
              </p>
              <p>
                Labs perform Performance Qualification (PQ) locally on NIST GIAB (HG001–HG007), SEQC2, or internal
                clinical controls using <InlineCode>moonwater.vcf-concordance</InlineCode> and the reproducible harness
                in <InlineCode>examples/proof-point-end-to-end/</InlineCode> (<InlineCode>--giab-dir</InlineCode>).
              </p>
            </CardContent>
          </Card>
        </div>
      </section>

      <section aria-labelledby="standards-traceability-heading" className="max-w-4xl space-y-4">
        <div className="space-y-1">
          <SectionHeading id="standards-traceability-heading">Standards Traceability Matrix</SectionHeading>
          <p className="text-sm text-muted-foreground">
            How Moonwater&apos;s contracts, tests, and audit artifacts map to external bioinformatics, cryptographic,
            and clinical quality standards.
          </p>
        </div>
        <div data-testid="standards-traceability-table" className="rounded-lg border">
          <Table>
            <caption className="sr-only">Standards traceability matrix</caption>
            <TableHeader>
              <TableRow className="hover:bg-transparent">
                <TableHead>Standard</TableHead>
                <TableHead>Body</TableHead>
                <TableHead>Moonwater scope</TableHead>
                <TableHead>Verification method</TableHead>
                <TableHead>Status</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {STANDARDS_TRACEABILITY.map((row) => (
                <TableRow key={row.standard}>
                  <TableCell className="max-w-52 whitespace-normal font-medium">
                    {row.href ? (
                      <Link to={row.href} className="underline decoration-border underline-offset-4 hover:decoration-foreground">
                        {row.standard}
                      </Link>
                    ) : (
                      row.standard
                    )}
                  </TableCell>
                  <TableCell className="whitespace-nowrap">
                    <Badge variant="outline" className="font-mono text-xs font-normal">{row.body}</Badge>
                  </TableCell>
                  <TableCell className="max-w-60 whitespace-normal text-sm text-muted-foreground">{row.scope}</TableCell>
                  <TableCell className="max-w-72 whitespace-normal text-sm text-muted-foreground">{row.verificationMethod}</TableCell>
                  <TableCell className="whitespace-nowrap">
                    <StatusBadge kind={row.statusKind}>{row.statusLabel}</StatusBadge>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      </section>

      <section aria-labelledby="lab-iq-oq-heading" className="max-w-4xl space-y-3">
        <div className="space-y-1">
          <SectionHeading id="lab-iq-oq-heading" className="flex items-center gap-2">
            <CheckCircle2 className="size-4 text-muted-foreground" />
            Run Your Own Lab IQ/OQ Verification Report
          </SectionHeading>
          <p className="text-sm text-muted-foreground">
            Regenerate a deterministic, host-specific Installation &amp; Operational Qualification (IQ/OQ) report
            covering all {VERIFICATION_COUNTS.totalTools} tools, 121 passing goldens, 16 recipes, 0-host-import WASM checks,
            and zero-dependency crate audits (AMP/CAP Roy et al. 2018 &amp; ISO 20397-2):
          </p>
        </div>
        <CodeBlock>{`# 1. Generate a signed Markdown IQ/OQ report on your workstation
python3 validation/tier2b/run_conformance.py --report-md moonwater-iq-oq.md

# 2. Optional: run live differential characterization + randomized fuzzing (510 checks)
python3 validation/differential/run_differential.py --require-all-refs
python3 validation/differential/fuzz_differential.py --seed 20261214 --cases 30`}</CodeBlock>
      </section>

      <section aria-labelledby="auditable-artifacts-heading" className="max-w-4xl space-y-4">
        <div className="space-y-1">
          <SectionHeading id="auditable-artifacts-heading">Auditable Source, CI &amp; Verification Harnesses</SectionHeading>
          <p className="text-sm text-muted-foreground">
            Inspect the full public Cargo workspace, CI run logs, Lean 4 proof workspace, shared internal format crates,
            and executable conformance harnesses directly on GitHub—never take a badge on faith.
          </p>
        </div>
        <div data-testid="auditable-artifacts-links" className="grid gap-4 md:grid-cols-2">
          <Card className="gap-3 shadow-none">
            <CardHeader className="pb-0">
              <CardTitle className="text-base">Repository, Releases &amp; CI</CardTitle>
              <CardDescription>Full commit history, release checksums, and automated CI logs.</CardDescription>
            </CardHeader>
            <CardContent className="space-y-2 text-sm">
              <ul className="space-y-1.5 text-muted-foreground">
                <li>
                  <a href={GITHUB_REPO_URL} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1.5 font-medium text-foreground underline underline-offset-4">
                    github.com/gmAnthony/Moonwater <ExternalLink className="size-3.5" />
                  </a>
                </li>
                <li>
                  <a href={GITHUB_RELEASES_URL} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1.5 text-foreground underline underline-offset-4">
                    GitHub Releases, Prebuilt CLI &amp; SHA256SUMS.txt <ExternalLink className="size-3.5" />
                  </a>
                </li>
                <li>
                  <a href={GITHUB_CI_WORKFLOW_URL} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1.5 text-foreground underline underline-offset-4">
                    GitHub Actions CI (<InlineCode>ci.yml</InlineCode>) <ExternalLink className="size-3.5" />
                  </a>
                </li>
                <li>
                  <a href={GITHUB_FORMAL_WORKFLOW_URL} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1.5 text-foreground underline underline-offset-4">
                    Lean 4 Proof Verification CI (<InlineCode>formal.yml</InlineCode>) <ExternalLink className="size-3.5" />
                  </a>
                </li>
              </ul>
            </CardContent>
          </Card>

          <Card className="gap-3 shadow-none">
            <CardHeader className="pb-0">
              <CardTitle className="text-base">Harnesses &amp; Shared Format Crates</CardTitle>
              <CardDescription>Executable verification scripts and internal zero-dep I/O crates.</CardDescription>
            </CardHeader>
            <CardContent className="space-y-2 text-sm">
              <ul className="space-y-1.5 text-muted-foreground">
                <li>
                  <a href={githubBlobUrl('validation/tier2b/run_conformance.py')} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1.5 text-foreground underline underline-offset-4">
                    <InlineCode>validation/tier2b/run_conformance.py</InlineCode> <ExternalLink className="size-3.5" />
                  </a>
                </li>
                <li>
                  <a href={githubBlobUrl('validation/differential/fuzz_differential.py')} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1.5 text-foreground underline underline-offset-4">
                    <InlineCode>validation/differential/fuzz_differential.py</InlineCode> <ExternalLink className="size-3.5" />
                  </a>
                </li>
                <li>
                  <a href={githubBlobUrl('validation/differential/ugly_data_gauntlet.py')} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1.5 text-foreground underline underline-offset-4">
                    <InlineCode>validation/differential/ugly_data_gauntlet.py</InlineCode> (28 clinic hazards) <ExternalLink className="size-3.5" />
                  </a>
                </li>
                <li>
                  <a href={githubBlobUrl('examples/proof-point-end-to-end/run_proof_point.py')} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1.5 text-foreground underline underline-offset-4">
                    <InlineCode>examples/proof-point-end-to-end/run_proof_point.py</InlineCode> <ExternalLink className="size-3.5" />
                  </a>
                </li>
                <li>
                  <a href={githubBlobUrl('docs/ecosystem-comparison.md')} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1.5 text-foreground underline underline-offset-4">
                    Ecosystem Comparison (<InlineCode>biowasm</InlineCode> · <InlineCode>noodles</InlineCode> · <InlineCode>htslib</InlineCode>) <ExternalLink className="size-3.5" />
                  </a>
                </li>
                <li>
                  <a href={githubTreeUrl('formal/lean/Moonwater')} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1.5 text-foreground underline underline-offset-4">
                    <InlineCode>formal/lean/Moonwater/</InlineCode> (Lean 4 proofs) <ExternalLink className="size-3.5" />
                  </a>
                </li>
              </ul>
              <div className="flex flex-wrap gap-1.5 pt-1">
                {Object.values(SHARED_FORMAT_CRATES).map((crate) => (
                  <a
                    key={crate.crateName}
                    href={githubTreeUrl(crate.repoPath)}
                    target="_blank"
                    rel="noreferrer"
                    className="inline-flex items-center gap-1 rounded-md border bg-muted/40 px-2 py-0.5 font-mono text-xs text-foreground transition-colors hover:bg-muted"
                  >
                    {crate.crateName}
                    <ExternalLink className="size-3 text-muted-foreground" />
                  </a>
                ))}
              </div>
            </CardContent>
          </Card>
        </div>
      </section>

      <section aria-labelledby="evidence-dimensions-heading" className="max-w-4xl space-y-4">
        <div className="space-y-1">
          <SectionHeading id="evidence-dimensions-heading">Catalog Evidence Dimensions</SectionHeading>
          <p className="text-sm text-muted-foreground">
            These dimensions stay separate in every catalog snapshot. A passing badge in one row never promotes another.
          </p>
        </div>
        <div className="rounded-lg border">
          <Table>
            <caption className="sr-only">Evidence dimensions</caption>
            <TableHeader>
              <TableRow className="hover:bg-transparent"><TableHead>Dimension</TableHead><TableHead>What it can say</TableHead></TableRow>
            </TableHeader>
            <TableBody>
              {[
                ['Tool maturity', 'planned, experimental, released, or deprecated'],
                ['Evidence provenance', 'illustrative, publisher-recorded, or browser-observed'],
                ['Component conformance', 'not tested, passed, failed, or passed with documented divergences'],
                ['Composition contracts', 'not checked, compatible, incompatible, or unknown'],
                ['Compiled equivalence', 'not tested, passed, or failed for one artifact'],
                ['Scientific validation', 'not provided, or provided with an explicit scope'],
              ].map(([dimension, meaning]) => (
                <TableRow key={dimension}>
                  <TableCell className="font-medium">{dimension}</TableCell>
                  <TableCell className="text-muted-foreground">{meaning}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      </section>

      <Prose>
        <p>An illustrative record, when one is published, exercises the catalog and is not a laboratory result. A browser run is browser-observed and does not replace publisher evidence. Passing the cases in a suite does not prove universal correctness or clinical suitability.</p>
        <p>Unknown comparison-policy versions are unavailable, not successful. Editing a demo parameter drops the published expected output unless another published example uses that exact configuration.</p>
        <p>Tested browsers: {testedBrowsers.join(', ')}. Other browsers are not claimed.</p>
      </Prose>
    </article>
  );
}

export function PrivacyAboutPage() {
  return (
    <article className="space-y-8">
      <PageHeader title="Privacy" description="Browsing and browser runs stay on this computer." />
      <Prose>
        <p>Browsing loads the catalog snapshot, its documents, and an asset only when you open the example, evidence note, or download that names it. The page does not fetch every WASM module with the catalog.</p>
        <p>Preparation fetches the module, fixture, and expected file for the selected example, then checks size and SHA-256. Execution happens in a worker. That worker replaces fetch, XMLHttpRequest, and WebSocket with functions that fail. Local files chosen in the browser workbench are read strictly into browser memory and never uploaded over the network.</p>
        <p>Cancel terminates the worker. A timeout also terminates it. The worker is not a general security sandbox; only reviewed module interfaces are wired to an adapter.</p>
        <p>The site does not use accounts, analytics, session recording, remote fonts, or an error service. It does not write run inputs, outputs, or configuration to local storage. URLs may contain the tool id, version, tab, example id, and catalog filters. They do not contain fixture bytes or parameter values.</p>
        <p>Export browser run report, Download provenance receipt, and Download recipe JSON are explicit local downloads. Receipts contain zero timestamps, hostnames, or file paths, and stay on this computer unless you move the file.</p>
        <p>The static preview sends a Content-Security-Policy that limits connections and workers to this origin. <InlineCode>script-src</InlineCode> also allows <InlineCode>wasm-unsafe-eval</InlineCode> so reviewed modules can compile. That token does not allow JavaScript eval. <InlineCode>npm run dev</InlineCode> does not send that policy, because the Vite development client needs a websocket. A production host must apply the headers in <InlineCode>web/deploy-headers.txt</InlineCode>. Hashing a file does not prove who wrote it.</p>
      </Prose>
    </article>
  );
}

export function NotFoundPage() {
  return (
    <Empty>
      <EmptyTitle>Page not in this catalog build</EmptyTitle>
      <EmptyDescription>The recipe composer and build jobs are not part of this build.</EmptyDescription>
      <Button asChild variant="outline" size="sm"><Link to="/tools">Browse tools</Link></Button>
    </Empty>
  );
}
