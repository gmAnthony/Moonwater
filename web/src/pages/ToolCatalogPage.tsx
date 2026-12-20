import { Link, useSearchParams } from 'react-router';
import { ArrowRight, Boxes, Compass, SearchX } from 'lucide-react';
import { useCatalog } from '../catalog/catalog-context.ts';
import { filterTools } from '../catalog/model.ts';
import { ComplexitySummary, Highlight, PageHeader, StatusBadge } from '../components/design.tsx';
import { maturityKind } from '../components/status.ts';
import { Badge } from '../components/ui/badge.tsx';
import { Empty, EmptyDescription, EmptyMedia, EmptyTitle } from '../components/ui/empty.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';
import { Tooltip, TooltipContent, TooltipTrigger } from '../components/ui/tooltip.tsx';
import { USABLE_TODAY_WEDGES } from './roadmapTracks.ts';
import { verificationTagsForTool } from './verificationProfiles.ts';

export function ToolCatalogPage() {
  const state = useCatalog();
  const [params] = useSearchParams();
  if (state.status !== 'ready') return null;
  const filters = {
    query: params.get('q') ?? '',
    domain: params.get('domain') ?? '',
    kind: params.get('kind') ?? '',
    maturity: params.get('maturity') ?? '',
    demo: params.get('demo') ?? '',
    target: params.get('target') ?? '',
  };
  const hasFilters = Object.values(filters).some(Boolean);
  const hasMoonwaterTools = state.catalog.snapshot.tools.some((tool) => tool.ref.id.startsWith('moonwater.'));
  const tools = filterTools(state.catalog, filters);
  return (
    <div className="space-y-8">
      <PageHeader
        title="Tools"
        description="Small, versioned Rust microtools for bioinformatics pipelines. Read the contract, copy the source, check the evidence, and run the examples in your browser."
      />
      {!hasFilters && hasMoonwaterTools ? (
        <section
          aria-label="Task-first quickstarts and roadmap"
          data-testid="catalog-workflow-quickstarts"
          className="rounded-lg border bg-muted/25 p-4"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
              Start with a zero-upload local workflow
            </p>
            <Link
              to="/about/roadmap"
              className="inline-flex items-center gap-1.5 text-xs font-medium text-foreground underline underline-offset-4"
            >
              <Compass className="size-3.5 text-muted-foreground" />
              View Roadmap (Now · Next · Later)
              <ArrowRight className="size-3" />
            </Link>
          </div>
          <div className="mt-3 grid gap-2.5 sm:grid-cols-2 xl:grid-cols-4">
            {USABLE_TODAY_WEDGES.map((wedge) => (
              <Link
                key={wedge.id}
                to={wedge.primaryHref}
                className="group rounded-md border bg-background p-3 transition-colors hover:bg-accent/50"
              >
                <span className="block font-mono text-[0.7rem] text-muted-foreground">{wedge.audience}</span>
                <span className="mt-0.5 flex items-center justify-between gap-1 text-sm font-medium text-foreground group-hover:underline">
                  <span>{wedge.primaryLabel}</span>
                  <ArrowRight className="size-3.5 shrink-0 text-muted-foreground" />
                </span>
              </Link>
            ))}
          </div>
        </section>
      ) : null}
      {state.catalog.snapshot.tools.length === 0 ? (
        <Empty>
          <EmptyMedia><Boxes /></EmptyMedia>
          <EmptyTitle>No tools yet</EmptyTitle>
          <EmptyDescription>This snapshot has no tools.</EmptyDescription>
        </Empty>
      ) : null}
      {state.catalog.snapshot.tools.length > 0 && tools.length === 0 ? (
        <Empty>
          <EmptyMedia><SearchX /></EmptyMedia>
          <EmptyTitle>No results</EmptyTitle>
          <EmptyDescription>No tools match these filters.</EmptyDescription>
        </Empty>
      ) : null}
      {tools.length > 0 ? (
        <div className="rounded-lg border">
          <Table className="min-w-[56rem]">
            <caption className="sr-only">Tool versions in this snapshot</caption>
            <TableHeader>
              <TableRow className="hover:bg-transparent">
                <TableHead>Name</TableHead>
                <TableHead>Version</TableHead>
                <TableHead>Maturity</TableHead>
                <TableHead>Domain</TableHead>
                <TableHead>Kind</TableHead>
                <TableHead>Complexity</TableHead>
                <TableHead>Verification</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {tools.map((tool) => {
                const next = new URLSearchParams(params);
                next.delete('example');
                next.set('tab', 'overview');
                const isFixture = tool.ref.id.startsWith('dev.') || tool.ref.id.startsWith('fixture.');
                const tags = verificationTagsForTool(tool.ref.id);
                const validationHref = `/tools/${tool.ref.id}/versions/${tool.ref.version}?tab=validation`;
                return (
                  <TableRow key={`${tool.ref.id}@${tool.ref.version}`}>
                    <TableCell>
                      <Link className="font-medium underline-offset-4 hover:underline" to={`/tools/${tool.ref.id}/versions/${tool.ref.version}?${next.toString()}`}>
                        <Highlight text={tool.name} query={filters.query} />
                      </Link>
                      <p className="mt-0.5 font-mono text-xs text-muted-foreground">{tool.ref.id}</p>
                    </TableCell>
                    <TableCell className="font-mono text-xs">{tool.ref.version}</TableCell>
                    <TableCell><StatusBadge kind={maturityKind(tool.maturity)}>{tool.maturity}</StatusBadge></TableCell>
                    <TableCell className="text-muted-foreground">{tool.domain}</TableCell>
                    <TableCell className="text-muted-foreground">{tool.kind}</TableCell>
                    <TableCell className="max-w-64 whitespace-normal">
                      <ComplexitySummary
                        complexity={state.catalog.documents.documentation.find((doc) => doc.id === tool.documentationRef)?.complexity}
                        to={`/tools/${tool.ref.id}/versions/${tool.ref.version}?tab=contract`}
                      />
                    </TableCell>
                    <TableCell>
                      {tags.length > 0 ? (
                        <div className="flex flex-wrap items-center gap-1">
                          {tags.map((tag) => (
                            <Tooltip key={tag.label}>
                              <TooltipTrigger asChild>
                                <Link
                                  to={validationHref}
                                  className="rounded-sm outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50"
                                >
                                  <Badge
                                    variant={tag.label === 'Lean 4' ? 'secondary' : 'outline'}
                                    className="font-mono text-[0.7rem] font-normal transition-colors hover:bg-accent"
                                  >
                                    {tag.label}
                                  </Badge>
                                </Link>
                              </TooltipTrigger>
                              <TooltipContent className="max-w-xs">{tag.detail}</TooltipContent>
                            </Tooltip>
                          ))}
                        </div>
                      ) : (
                        <span className="text-xs text-muted-foreground">{isFixture ? 'Dev fixture' : 'Component goldens'}</span>
                      )}
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </div>
      ) : null}
    </div>
  );
}

