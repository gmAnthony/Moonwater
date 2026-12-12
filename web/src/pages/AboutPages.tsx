import type { ReactNode } from 'react';
import { Link, useParams } from 'react-router';
import constitutionSource from '../../../CONSTITUTION.md?raw';
import differentialSource from '../../../docs/differential-characterization.md?raw';
import forAgentsSource from '../../../docs/for-agents.md?raw';
import formalVerificationSource from '../../../docs/formal-verification.md?raw';
import roadmapSource from '../../../docs/roadmap.md?raw';
import { InlineCode, PageHeader } from '../components/design.tsx';
import { FormalProofTabs } from '../components/FormalProofViewer.tsx';
import { Markdown } from '../components/Markdown.tsx';
import { extractHeadings } from '../components/markdown-helpers.ts';
import { Badge } from '../components/ui/badge.tsx';
import { Button } from '../components/ui/button.tsx';
import { Empty, EmptyDescription, EmptyTitle } from '../components/ui/empty.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';
import { testedBrowsers } from '../workbench/policy.ts';
import { DECISIONS, findDecision } from './decisions.ts';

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
  return (
    <article className="space-y-8">
      <PageHeader
        title="Roadmap"
        description="Why Project Moonwater exists, how we decide what belongs here, what is shipped, and what comes next."
      />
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
    <article className="space-y-8">
      <PageHeader title="Validation" description="These dimensions stay separate. A green-looking word in one row does not promote the others." />
      <div className="max-w-3xl rounded-lg border bg-muted/30 p-4 text-sm leading-6 text-foreground/90">
        <p className="font-medium text-foreground">Benchmarked ≠ Component-Verified ≠ Clinically Validated</p>
        <p className="mt-1 text-muted-foreground">
          Benchmarks measure speed and memory on a workload. Component verification checks whether a microtool obeys its
          written contract across inputs, thread counts, and native/WASM targets. Clinical or scientific validation is
          fitness for a specific assay or medical decision on real samples—and always belongs to the laboratory or study.
          Read more in the <Link to="/about/roadmap" className="text-foreground underline underline-offset-4">Roadmap</Link>,{' '}
          <Link to="/about/decisions" className="text-foreground underline underline-offset-4">Decisions</Link>, and{' '}
          <Link to="/about/constitution" className="text-foreground underline underline-offset-4">Constitution</Link>.
        </p>
      </div>
      <div className="max-w-3xl rounded-lg border">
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
      <Prose>
        <p>
          For live side-by-side comparisons against established community tools (<InlineCode>seqkit</InlineCode>,{' '}
          <InlineCode>bedtools</InlineCode>, and <InlineCode>bcftools</InlineCode>)—including every exact agreement,
          every documented deliberate divergence, and known scope boundaries—read the{' '}
          <Link
            to="/about/validation/differential"
            className="text-foreground underline underline-offset-4"
          >
            Differential Characterization Report
          </Link>{' '}
          (Tier 2 component verification, not clinical validation).
        </p>
        <p>
          For machine-checked mathematical proofs of Moonwater&apos;s core algorithm specifications across all valid
          inputs (half-open interval algebra, Tan et al. VCF normalization, and ADR-0006 parallel reduction), read the{' '}
          <Link
            to="/about/validation/formal"
            className="text-foreground underline underline-offset-4"
          >
            Formal Verification Pilot (Lean 4)
          </Link>{' '}
          (Tier 2a specification proofs, not yet Rust implementation extraction and not clinical validation).
        </p>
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
