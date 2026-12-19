import { useState } from 'react';
import { Link } from 'react-router';
import { Check, ChevronDown, ChevronRight, Copy, Download, ExternalLink, FileCode2, ShieldCheck } from 'lucide-react';
import { GITHUB_FORMAL_WORKFLOW_URL, githubBlobUrl, githubTreeUrl } from '../lib/links.ts';
import {
  FORMAL_MODULES,
  LEAN_TOOLCHAIN,
  LEAN_VERSION_LABEL,
  formalProofForTool,
} from '../pages/formalProofs.ts';
import { Mono } from './design.tsx';
import { downloadBytes } from './download.ts';
import { Badge } from './ui/badge.tsx';
import { Button } from './ui/button.tsx';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from './ui/collapsible.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from './ui/table.tsx';
import { Tabs, TabsContent, TabsList, TabsTrigger } from './ui/tabs.tsx';

export function FormalProofSourceBlock({
  filename,
  repoPath,
  source,
  lineCount,
}: {
  filename: string;
  repoPath: string;
  source: string;
  lineCount: number;
}) {
  const [copied, setCopied] = useState<'idle' | 'copied' | 'failed'>('idle');

  async function handleCopy() {
    try {
      await navigator.clipboard.writeText(source);
      setCopied('copied');
    } catch {
      setCopied('failed');
    }
  }

  function handleDownload() {
    downloadBytes(filename, new TextEncoder().encode(source), 'text/plain;charset=utf-8');
  }

  return (
    <article className="overflow-hidden rounded-lg border bg-background">
      <div className="flex flex-wrap items-center justify-between gap-3 border-b bg-muted/40 px-4 py-2.5">
        <div className="min-w-0">
          <p className="font-mono text-sm font-medium text-foreground">{filename}</p>
          <p className="font-mono text-xs text-muted-foreground">
            {repoPath} · {lineCount} lines · MIT OR Apache-2.0
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button asChild variant="ghost" size="sm">
            <a href={githubBlobUrl(repoPath)} target="_blank" rel="noreferrer">
              <ExternalLink /> GitHub
            </a>
          </Button>
          <Button type="button" variant="ghost" size="sm" onClick={handleDownload}>
            <Download /> Download .lean
          </Button>
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="bg-background"
            onClick={() => void handleCopy()}
          >
            {copied === 'copied' ? <Check /> : <Copy />}
            {copied === 'copied' ? 'Copied' : 'Copy'}
          </Button>
        </div>
      </div>
      {copied === 'failed' ? (
        <p className="border-b px-4 py-2 text-xs text-muted-foreground">
          Clipboard access was unavailable. Use Download .lean instead.
        </p>
      ) : null}
      <pre
        aria-label={`Lean 4 proof source for ${filename}`}
        className="max-h-[32rem] overflow-auto bg-muted/20 p-4 font-mono text-[0.8125rem] leading-relaxed text-foreground"
      >
        <code>{source}</code>
      </pre>
    </article>
  );
}

export function FormalProofTabs() {
  const defaultModuleId = FORMAL_MODULES[0]?.id ?? 'VcfNormalize';

  return (
    <div data-testid="formal-proof-tabs" className="max-w-4xl space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border bg-muted/30 px-4 py-3 text-sm">
        <div className="space-y-1">
          <p className="flex items-center gap-2 font-medium text-foreground">
            <ShieldCheck className="size-4 text-muted-foreground" />
            Specification proofs (Lean 4 · Tier 2a)
          </p>
          <p className="text-xs leading-5 text-muted-foreground">
            Bundled offline from{' '}
            <a
              href={githubTreeUrl('formal/lean/Moonwater')}
              target="_blank"
              rel="noreferrer"
              className="text-foreground underline underline-offset-4"
            >
              <Mono>formal/lean/Moonwater/</Mono>
            </a>
            {' '}and checked in{' '}
            <a
              href={GITHUB_FORMAL_WORKFLOW_URL}
              target="_blank"
              rel="noreferrer"
              className="text-foreground underline underline-offset-4"
            >
              GitHub Actions (<Mono>formal.yml</Mono>)
            </a>
            . Machine-checked properties of the written mathematical specifications across all inputs — distinct from
            Rust parser/I/O equivalence (future Aeneas/Kani milestone) and Tier 3 clinical/scientific validation (
            <Mono>not-provided</Mono>).
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          <Badge variant="secondary">zero sorry · {LEAN_VERSION_LABEL}</Badge>
          <Badge variant="outline">{LEAN_TOOLCHAIN}</Badge>
        </div>
      </div>

      <Tabs defaultValue={defaultModuleId}>
        <TabsList aria-label="Lean 4 proof modules" className="justify-start">
          {FORMAL_MODULES.map((module) => (
            <TabsTrigger key={module.id} value={module.id} className="flex-none font-mono text-xs sm:text-sm">
              {module.filename}
            </TabsTrigger>
          ))}
        </TabsList>

        {FORMAL_MODULES.map((module) => (
          <TabsContent key={module.id} value={module.id} className="space-y-4 pt-1">
            <div className="space-y-3 rounded-lg border bg-muted/20 p-4">
              <div className="flex flex-wrap items-start justify-between gap-2">
                <p className="max-w-3xl text-sm leading-6 text-foreground/90">{module.summary}</p>
                <Badge variant="muted">{module.lineCount} lines</Badge>
              </div>

              <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
                <span>Covered tools:</span>
                {module.tools.map((toolId) => (
                  <Link
                    key={toolId}
                    to={`/tools/${toolId}?tab=validation`}
                    className="rounded border bg-background px-2 py-0.5 font-mono text-foreground transition-colors hover:bg-muted"
                  >
                    {toolId}
                  </Link>
                ))}
              </div>

              {module.theorems.length > 0 ? (
                <div className="space-y-2 pt-1">
                  <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
                    Audited theorems &amp; axioms ({module.theorems.length})
                  </p>
                  <ul className="space-y-2">
                    {module.theorems.map((theorem) => (
                      <li
                        key={theorem.name}
                        className="flex flex-wrap items-baseline justify-between gap-2 rounded-md border bg-background px-3 py-2 text-xs"
                      >
                        <div className="min-w-0 space-y-0.5">
                          <p className="font-mono font-medium text-foreground">{theorem.name}</p>
                          <p className="leading-5 text-muted-foreground">{theorem.summary}</p>
                        </div>
                        <Badge variant="muted" className="shrink-0">
                          [{theorem.axioms.length > 0 ? theorem.axioms.join(', ') : 'none'}]
                        </Badge>
                      </li>
                    ))}
                  </ul>
                </div>
              ) : (
                <div className="flex flex-wrap items-center gap-2 pt-1 text-xs text-muted-foreground">
                  <Badge variant="secondary">
                    {FORMAL_MODULES.reduce((sum, item) => sum + item.theorems.length, 0)} /{' '}
                    {FORMAL_MODULES.reduce((sum, item) => sum + item.theorems.length, 0)} theorems audited
                  </Badge>
                  <span>
                    Runs <Mono>#print axioms</Mono> across all seven proof modules in{' '}
                    <Mono>scripts/ci/check-formal.sh</Mono> to reject <Mono>sorryAx</Mono> and custom axioms.
                  </span>
                </div>
              )}
            </div>

            <FormalProofSourceBlock
              filename={module.filename}
              repoPath={module.repoPath}
              source={module.source}
              lineCount={module.lineCount}
            />
          </TabsContent>
        ))}
      </Tabs>
    </div>
  );
}

export function ToolFormalProofCard({ toolId }: { toolId: string }) {
  const proof = formalProofForTool(toolId);
  const [open, setOpen] = useState(false);

  if (!proof) return null;

  return (
    <article
      data-testid="tool-formal-proof-card"
      className="space-y-4 rounded-lg border bg-muted/20 p-4"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="flex items-center gap-2 text-sm font-semibold tracking-tight text-foreground">
          <ShieldCheck className="size-4 text-muted-foreground" />
          Specification proofs (Lean 4 · Tier 2a)
        </h2>
        <Badge variant="secondary">zero sorry · {LEAN_VERSION_LABEL}</Badge>
      </div>

      <p className="text-sm leading-6 text-muted-foreground">
        Machine-checked properties of the written mathematical specification across all inputs. Does not extract Rust
        parser/I/O code or claim clinical validation.
      </p>

      <div className="overflow-hidden rounded-lg border bg-background">
        <Table>
          <caption className="sr-only">Lean 4 specification theorems for {toolId}</caption>
          <TableHeader>
            <TableRow className="hover:bg-transparent">
              <TableHead>Theorem</TableHead>
              <TableHead>Specification property</TableHead>
              <TableHead>Audited axioms</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {proof.theorems.map((theorem) => (
              <TableRow key={theorem.name}>
                <TableCell className="align-top font-mono text-[0.8125rem] font-medium text-foreground">
                  {theorem.name}
                </TableCell>
                <TableCell className="align-top whitespace-normal text-sm text-muted-foreground">
                  {theorem.summary}
                </TableCell>
                <TableCell className="align-top">
                  <Badge variant="muted">
                    [{theorem.axioms.length > 0 ? theorem.axioms.join(', ') : 'none'}]
                  </Badge>
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>

      <Collapsible open={open} onOpenChange={setOpen}>
        <div className="flex flex-wrap items-center justify-between gap-3">
          <CollapsibleTrigger asChild>
            <Button type="button" variant="outline" size="sm" className="bg-background">
              {open ? <ChevronDown /> : <ChevronRight />}
              <FileCode2 />
              {open
                ? `Hide Lean 4 proof source (${proof.module.filename})`
                : `View Lean 4 proof source (${proof.module.filename})`}
            </Button>
          </CollapsibleTrigger>
          <Link
            to="/about/validation/formal"
            className="text-sm font-medium text-foreground underline underline-offset-4 transition-colors hover:text-foreground/80"
          >
            Read full Formal Verification Pilot →
          </Link>
        </div>
        <CollapsibleContent className="pt-3">
          <FormalProofSourceBlock
            filename={proof.module.filename}
            repoPath={proof.module.repoPath}
            source={proof.module.source}
            lineCount={proof.module.lineCount}
          />
        </CollapsibleContent>
      </Collapsible>
    </article>
  );
}
