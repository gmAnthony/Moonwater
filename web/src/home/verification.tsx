import { Link } from 'react-router';
import { ChevronDown } from 'lucide-react';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '../components/ui/collapsible.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';
import { Tooltip, TooltipContent, TooltipTrigger } from '../components/ui/tooltip.tsx';
import { githubTreeUrl } from '../lib/links.ts';
import { cn } from '../lib/utils.ts';
import { LAST_RUN, LAYERS, layerCounts, layerDetail, sortByDepth, type ToolLayers } from '../verification/levels.ts';

const fmt = new Intl.NumberFormat('en-US');

function formatDate(iso: string): string {
  return new Date(`${iso}T00:00:00Z`).toLocaleDateString('en-US', { year: 'numeric', month: 'long', day: 'numeric', timeZone: 'UTC' });
}

export function VerificationLayers({ tools }: { tools: readonly ToolLayers[] }) {
  const counts = layerCounts(tools);
  return (
    <ol className="grid gap-8 sm:grid-cols-2 sm:gap-10 lg:grid-cols-5 lg:gap-8">
      {LAYERS.map((layer, index) => (
        <li key={layer.id} className="space-y-2 border-t pt-4">
          <p className="mw-num flex justify-between gap-2 text-xs text-muted-foreground">
            <span>{String(index + 1).padStart(2, '0')}</span>
            <span data-testid={`layer-count-${layer.id}`}>{counts[layer.id]} of {tools.length} tools</span>
          </p>
          <h3 className="text-lg font-medium tracking-tight">{layer.title}</h3>
          <p className="text-sm leading-6 text-muted-foreground">{layer.body}</p>
          <p className="mw-num text-xs text-muted-foreground">{layer.runs === 'every change' ? 'CI, every change' : 'By hand, recorded'}</p>
        </li>
      ))}
    </ol>
  );
}

/** One column per tool, one row per layer: ink where the layer exists, faint where it doesn't. */
export function VerificationGrid({ tools }: { tools: readonly ToolLayers[] }) {
  const ordered = sortByDepth(tools);
  return (
    <figure className="space-y-4" data-testid="verification-grid">
      <div className="overflow-x-auto">
        <div className="flex min-w-[42rem] gap-[3px]">
          <div className="flex w-40 shrink-0 flex-col gap-[3px] pr-3" aria-hidden="true">
            {LAYERS.map((layer) => (
              <div key={layer.id} className="h-4 truncate text-xs leading-4 text-muted-foreground">{layer.title}</div>
            ))}
          </div>
          {ordered.map((tool) => (
            <Tooltip key={tool.id}>
              <TooltipTrigger asChild>
                <Link
                  to={`/tools/${tool.id}`}
                  aria-label={`${tool.name}: ${LAYERS.filter((layer) => tool.has[layer.id]).map((layer) => layer.title).join(', ')}`}
                  className="group flex min-w-0 flex-1 flex-col gap-[3px] rounded-[2px] outline-offset-2"
                >
                  {LAYERS.map((layer) => (
                    <span
                      key={layer.id}
                      className={cn('h-4 rounded-[2px] transition-opacity group-hover:opacity-70', tool.has[layer.id] ? 'bg-foreground' : 'bg-[var(--faint)]')}
                    />
                  ))}
                </Link>
              </TooltipTrigger>
              <TooltipContent side="top" className="text-left">
                <p className="font-mono">{tool.name}</p>
                <ul className="mt-1 space-y-0.5 opacity-80">
                  {LAYERS.map((layer) => (
                    <li key={layer.id}>{layer.title}: {layerDetail(tool, layer.id)}</li>
                  ))}
                </ul>
              </TooltipContent>
            </Tooltip>
          ))}
        </div>
      </div>
      <figcaption className="max-w-3xl text-xs leading-5 text-muted-foreground">
        Each column is one of the {tools.length} tools, deepest first; hover or focus a column for its details. Read from the repository at build time: a
        layer counts only if a test, script or proof in the repository exercises it.
      </figcaption>
    </figure>
  );
}

export function VerificationTable({ tools }: { tools: readonly ToolLayers[] }) {
  return (
    <Table className="mw-table min-w-[44rem]">
      <TableHeader>
        <TableRow>
          <TableHead>Tool</TableHead>
          <TableHead className="text-right">Unit tests</TableHead>
          <TableHead>Oracle</TableHead>
          <TableHead>Cross-validated with</TableHead>
          <TableHead>Fuzzed</TableHead>
          <TableHead>Proof</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {sortByDepth(tools).map((tool) => (
          <TableRow key={tool.id}>
            <TableCell>
              <Link to={`/tools/${tool.id}`} className="font-mono text-xs underline decoration-border underline-offset-4 hover:decoration-foreground">{tool.name}</Link>
            </TableCell>
            <TableCell className="mw-num text-right">{tool.unitTests}</TableCell>
            <TableCell className="text-muted-foreground">{tool.oracle ? 'Python' : '–'}</TableCell>
            <TableCell className="font-mono text-xs">{tool.crossCheck.length ? tool.crossCheck.join(', ') : <span className="text-muted-foreground">–</span>}</TableCell>
            <TableCell className="text-muted-foreground">{tool.fuzzed ? 'Yes' : '–'}</TableCell>
            <TableCell className="text-muted-foreground">{tool.proved ? 'Lean 4' : '–'}</TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}

export function VerificationSection({ tools }: { tools: readonly ToolLayers[] }) {
  const run = LAST_RUN;
  return (
    <>
      <VerificationLayers tools={tools} />
      <VerificationGrid tools={tools} />
      <p className="max-w-3xl text-sm leading-6 text-muted-foreground" data-testid="verification-last-run">
        <span className="font-medium text-foreground">Where each layer runs.</span> Tests, oracles and proofs run in CI on every change. The CI machines don’t
        have the reference tools installed, so cross-validation and fuzzing are run by hand. The last run, on {formatDate(run.recordedOn)} at{' '}
        <span className="mw-num">{run.version}</span>, agreed on <span className="mw-num">{run.differential.passed}</span> of{' '}
        <span className="mw-num">{run.differential.total}</span> differential cases and all <span className="mw-num">{fmt.format(run.fuzz.checks)}</span> fuzzed
        checks, against {run.references}.{' '}
        <a href={githubTreeUrl(run.recordDir)} className="text-foreground underline decoration-border underline-offset-4 hover:decoration-foreground">The records</a>
      </p>
      <Collapsible>
        <CollapsibleTrigger className="group inline-flex items-center gap-1 text-left text-sm underline decoration-border underline-offset-4 hover:decoration-foreground">
          Every tool, layer by layer <ChevronDown aria-hidden="true" className="size-3.5 transition-transform group-data-[state=open]:rotate-180" />
        </CollapsibleTrigger>
        <CollapsibleContent className="mt-4 overflow-x-auto">
          <VerificationTable tools={tools} />
        </CollapsibleContent>
      </Collapsible>
    </>
  );
}
